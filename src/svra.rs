use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use walkdir::WalkDir;

const MAGIC: &[u8; 4] = b"SVRA";
const VERSION: u16 = 1;
const HEADER_FLAGS: u16 = 0;
const BLOCK_SIZE: usize = 1024 * 1024;
const MAX_PATH_BYTES: usize = 32 * 1024;
const MAX_ENTRIES: u32 = 1_000_000;
const MAX_BLOCKS_PER_FILE: u32 = 4_194_304;
const CODEC_RAW: u8 = 0;
const CODEC_LZ4: u8 = 1;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug)]
pub struct ArchiveEntry {
    pub path: String,
    pub is_directory: bool,
    pub size: u64,
    pub packed_size: u64,
}

#[derive(Debug)]
struct SourceEntry {
    source: PathBuf,
    archive_path: String,
    size: u64,
    is_directory: bool,
}

/// Creates a native SilverArchive archive. The SVRA container is our own versioned
/// format; its independent 1 MiB blocks use the pure-Rust LZ4 block codec.
pub fn create_archive<F>(
    inputs: &[PathBuf],
    destination: &Path,
    mut progress: F,
) -> Result<(), String>
where
    F: FnMut(f32, &str),
{
    if inputs.is_empty() {
        return Err("Añade al menos un archivo o una carpeta.".to_owned());
    }
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("No se pudo crear la carpeta de destino: {error}"))?;
    }
    if destination.exists() {
        return Err("El archivo de destino ya existe. Elige otro nombre para evitar sobrescribir datos.".to_owned());
    }

    progress(0.01, "Analizando archivos para SVRA");
    let (entries, total_size) = collect_entries(inputs, destination)?;
    if entries.is_empty() {
        return Err("No se encontraron archivos compatibles para comprimir.".to_owned());
    }
    if entries.len() > MAX_ENTRIES as usize {
        return Err("El archivo contiene demasiadas entradas para SVRA v1.".to_owned());
    }

    let (temporary_file, temporary_path) = create_temporary_file(destination)?;
    let write_result = write_archive(
        temporary_file,
        &entries,
        total_size,
        &mut progress,
    );

    if let Err(error) = write_result {
        let _ = fs::remove_file(&temporary_path);
        return Err(error);
    }

    if let Err(error) = fs::rename(&temporary_path, destination) {
        let _ = fs::remove_file(&temporary_path);
        return Err(format!("No se pudo finalizar el archivo SVRA: {error}"));
    }

    progress(1.0, "Archivo SVRA creado");
    Ok(())
}

fn write_archive<F>(
    file: File,
    entries: &[SourceEntry],
    total_size: u64,
    progress: &mut F,
) -> Result<(), String>
where
    F: FnMut(f32, &str),
{
    let mut writer = BufWriter::with_capacity(BLOCK_SIZE, file);

    writer.write_all(MAGIC).map_err(io_error("escribiendo la firma SVRA"))?;
    write_u16(&mut writer, VERSION)?;
    write_u16(&mut writer, HEADER_FLAGS)?;
    write_u32(&mut writer, BLOCK_SIZE as u32)?;
    write_u32(&mut writer, entries.len() as u32)?;
    write_u64(&mut writer, total_size)?;

    let mut processed = 0_u64;
    let mut block_buffer = vec![0_u8; BLOCK_SIZE];

    for (entry_index, entry) in entries.iter().enumerate() {
        validate_relative_path(&entry.archive_path).map_err(|error| {
            format!("No se puede incluir {} en SVRA: {error}", entry.source.display())
        })?;
        let path_bytes = entry.archive_path.as_bytes();
        if path_bytes.is_empty() || path_bytes.len() > MAX_PATH_BYTES {
            return Err(format!("La ruta es demasiado larga para SVRA: {}", entry.archive_path));
        }

        writer
            .write_all(&[if entry.is_directory { 1 } else { 0 }])
            .map_err(io_error("escribiendo el tipo de entrada"))?;
        write_u32(&mut writer, path_bytes.len() as u32)?;
        writer
            .write_all(path_bytes)
            .map_err(io_error("escribiendo el nombre de la entrada"))?;
        write_u64(&mut writer, entry.size)?;

        let block_count = if entry.is_directory {
            0
        } else {
            entry.size.div_ceil(BLOCK_SIZE as u64)
        };
        let block_count = u32::try_from(block_count)
            .map_err(|_| "El archivo supera el límite de bloques de SVRA v1.".to_owned())?;
        if block_count > MAX_BLOCKS_PER_FILE {
            return Err(format!("El archivo es demasiado grande para SVRA v1: {}", entry.source.display()));
        }
        write_u32(&mut writer, block_count)?;

        if entry.is_directory {
            progress(
                ((entry_index + 1) as f32 / entries.len() as f32).min(0.99),
                &format!("Añadiendo carpeta {}", entry.archive_path),
            );
            continue;
        }

        let mut source = File::open(&entry.source)
            .map_err(|error| format!("No se pudo abrir {}: {error}", entry.source.display()))?;

        let mut remaining = entry.size;
        while remaining > 0 {
            let expected = remaining.min(BLOCK_SIZE as u64) as usize;
            source
                .read_exact(&mut block_buffer[..expected])
                .map_err(|error| format!("El archivo cambió o no se pudo leer {}: {error}", entry.source.display()))?;

            let raw = &block_buffer[..expected];
            let compressed = lz4_flex::block::compress(raw);
            let (codec, payload): (u8, &[u8]) = if compressed.len() < raw.len() {
                (CODEC_LZ4, &compressed)
            } else {
                (CODEC_RAW, raw)
            };

            write_u32(&mut writer, expected as u32)?;
            write_u32(&mut writer, payload.len() as u32)?;
            writer
                .write_all(&[codec])
                .map_err(io_error("escribiendo el identificador del compresor"))?;
            write_u32(&mut writer, crc32fast::hash(raw))?;
            writer
                .write_all(payload)
                .map_err(io_error("escribiendo un bloque comprimido"))?;

            remaining -= expected as u64;
            processed = processed.saturating_add(expected as u64);
            let fraction = if total_size > 0 {
                (processed as f64 / total_size as f64).min(0.99) as f32
            } else {
                0.99
            };
            progress(fraction, &format!("Comprimiendo {}", entry.archive_path));
        }

        let mut extra = [0_u8; 1];
        if source.read(&mut extra).map_err(io_error("verificando el tamaño del archivo"))? != 0 {
            return Err(format!("El archivo cambió de tamaño durante la compresión: {}", entry.source.display()));
        }
    }

    writer.flush().map_err(io_error("vaciando el archivo SVRA"))?;
    Ok(())
}


/// Reads the SVRA directory index without decompressing file data.
pub fn list_entries(archive_path: &Path) -> Result<Vec<ArchiveEntry>, String> {
    if !archive_path.is_file() {
        return Err("Selecciona un archivo SVRA válido.".to_owned());
    }

    let file = File::open(archive_path)
        .map_err(|error| format!("No se pudo abrir el archivo SVRA: {error}"))?;
    let archive_length = file.metadata()
        .map_err(|error| format!("No se pudo consultar el archivo SVRA: {error}"))?
        .len();
    let mut reader = BufReader::with_capacity(BLOCK_SIZE, file);

    let mut magic = [0_u8; 4];
    reader.read_exact(&mut magic).map_err(invalid_archive("cabecera incompleta"))?;
    if &magic != MAGIC {
        return Err("La firma del archivo no corresponde a SVRA.".to_owned());
    }
    let version = read_u16(&mut reader)?;
    if version != VERSION {
        return Err(format!("Versión SVRA no compatible: {version}."));
    }
    if read_u16(&mut reader)? != HEADER_FLAGS {
        return Err("El archivo SVRA contiene indicadores desconocidos.".to_owned());
    }
    if read_u32(&mut reader)? as usize != BLOCK_SIZE {
        return Err("El tamaño de bloque SVRA no es compatible.".to_owned());
    }

    let entry_count = read_u32(&mut reader)?;
    if entry_count > MAX_ENTRIES {
        return Err("El archivo SVRA declara demasiadas entradas.".to_owned());
    }
    let declared_total_size = read_u64(&mut reader)?;

    let mut entries = Vec::with_capacity(entry_count.min(100_000) as usize);
    let mut seen_paths = HashSet::new();
    let mut total_size = 0_u64;

    for _ in 0..entry_count {
        let mut kind = [0_u8; 1];
        reader.read_exact(&mut kind).map_err(invalid_archive("tipo de entrada incompleto"))?;
        if kind[0] > 1 {
            return Err("El archivo SVRA contiene un tipo de entrada desconocido.".to_owned());
        }

        let path_len = read_u32(&mut reader)? as usize;
        if path_len == 0 || path_len > MAX_PATH_BYTES {
            return Err("El archivo SVRA contiene una ruta con longitud inválida.".to_owned());
        }
        let mut path_bytes = vec![0_u8; path_len];
        reader.read_exact(&mut path_bytes).map_err(invalid_archive("ruta incompleta"))?;
        let path = String::from_utf8(path_bytes)
            .map_err(|_| "El archivo SVRA contiene una ruta UTF-8 inválida.".to_owned())?;
        validate_relative_path(&path)?;

        if !seen_paths.insert(path.to_lowercase()) {
            return Err(format!("Ruta duplicada dentro del archivo SVRA: {path}"));
        }

        let size = read_u64(&mut reader)?;
        let block_count = read_u32(&mut reader)?;
        let is_directory = kind[0] == 1;

        if is_directory && (size != 0 || block_count != 0) {
            return Err(format!("Metadatos inválidos para la carpeta {path}."));
        }
        if !is_directory {
            let expected = size.div_ceil(BLOCK_SIZE as u64);
            if expected != block_count as u64 || block_count > MAX_BLOCKS_PER_FILE {
                return Err(format!("Cantidad de bloques inválida para {path}."));
            }
        }

        let mut remaining = size;
        let mut packed_size = 0_u64;
        for _ in 0..block_count {
            let raw_len = read_u32(&mut reader)?;
            let stored_len = read_u32(&mut reader)?;
            let mut codec = [0_u8; 1];
            reader.read_exact(&mut codec).map_err(invalid_archive("codec incompleto"))?;
            let _checksum = read_u32(&mut reader)?;

            let expected_raw = remaining.min(BLOCK_SIZE as u64) as u32;
            if raw_len != expected_raw || stored_len == 0 || stored_len > BLOCK_SIZE as u32 {
                return Err(format!("Tamaño de bloque inválido en {path}."));
            }
            match codec[0] {
                CODEC_RAW if stored_len == raw_len => {}
                CODEC_LZ4 => {}
                _ => return Err(format!("Codec inválido o desconocido en {path}.")),
            }

            reader.seek(SeekFrom::Current(i64::from(stored_len)))
                .map_err(invalid_archive("bloque incompleto"))?;
            if reader.stream_position().map_err(io_error("comprobando el bloque"))? > archive_length {
                return Err(format!("El bloque de datos de {path} está truncado."));
            }
            remaining -= raw_len as u64;
            packed_size = packed_size.saturating_add(13 + u64::from(stored_len));
        }

        if remaining != 0 {
            return Err(format!("El contenido de {path} está incompleto."));
        }
        if !is_directory {
            total_size = total_size.saturating_add(size);
        }
        entries.push(ArchiveEntry {
            path,
            is_directory,
            size,
            packed_size,
        });
    }

    if total_size != declared_total_size {
        return Err("El tamaño total declarado no coincide con el índice SVRA.".to_owned());
    }

    let mut trailing = [0_u8; 1];
    if reader.read(&mut trailing).map_err(io_error("comprobando el final del SVRA"))? != 0 {
        return Err("El archivo SVRA contiene datos adicionales no reconocidos.".to_owned());
    }

    Ok(entries)
}

pub fn extract_archive<F>(
    archive_path: &Path,
    destination: &Path,
    progress: F,
) -> Result<(), String>
where
    F: FnMut(f32, &str),
{
    extract_archive_internal(archive_path, destination, None, progress)
}

pub fn extract_selected<F>(
    archive_path: &Path,
    destination: &Path,
    selected_paths: &[String],
    progress: F,
) -> Result<(), String>
where
    F: FnMut(f32, &str),
{
    if selected_paths.is_empty() {
        return Err("Selecciona al menos un elemento para extraer.".to_owned());
    }
    let selected = selected_paths.iter().cloned().collect::<HashSet<_>>();
    extract_archive_internal(archive_path, destination, Some(&selected), progress)
}

fn extract_archive_internal<F>(
    archive_path: &Path,
    destination: &Path,
    selected: Option<&HashSet<String>>,
    mut progress: F,
) -> Result<(), String>
where
    F: FnMut(f32, &str),
{
    if !archive_path.is_file() {
        return Err("Selecciona un archivo SVRA válido.".to_owned());
    }

    fs::create_dir_all(destination)
        .map_err(|error| format!("No se pudo crear la carpeta de extracción: {error}"))?;
    let root = destination
        .canonicalize()
        .map_err(|error| format!("No se pudo resolver la carpeta de extracción: {error}"))?;

    let file = File::open(archive_path)
        .map_err(|error| format!("No se pudo abrir el archivo SVRA: {error}"))?;
    let archive_length = file.metadata()
        .map_err(|error| format!("No se pudo consultar el archivo SVRA: {error}"))?
        .len();
    let mut reader = BufReader::with_capacity(BLOCK_SIZE, file);

    let mut magic = [0_u8; 4];
    reader.read_exact(&mut magic).map_err(invalid_archive("cabecera incompleta"))?;
    if &magic != MAGIC {
        return Err("La firma del archivo no corresponde a SVRA.".to_owned());
    }

    let version = read_u16(&mut reader)?;
    if version != VERSION {
        return Err(format!("Versión SVRA no compatible: {version}. Esta versión admite SVRA v{VERSION}."));
    }

    let flags = read_u16(&mut reader)?;
    if flags != HEADER_FLAGS {
        return Err("El archivo SVRA contiene indicadores que esta versión no reconoce.".to_owned());
    }

    let block_size = read_u32(&mut reader)?;
    if block_size as usize != BLOCK_SIZE {
        return Err("El tamaño de bloque de este archivo SVRA no es compatible.".to_owned());
    }

    let entry_count = read_u32(&mut reader)?;
    if entry_count > MAX_ENTRIES {
        return Err("El archivo SVRA declara demasiadas entradas.".to_owned());
    }

    let declared_total_size = read_u64(&mut reader)?;
    let mut extracted_total = 0_u64;
    let mut seen_paths = HashSet::new();

    for entry_index in 0..entry_count {
        let mut kind = [0_u8; 1];
        reader.read_exact(&mut kind).map_err(invalid_archive("tipo de entrada incompleto"))?;
        if kind[0] > 1 {
            return Err("El archivo SVRA contiene un tipo de entrada desconocido.".to_owned());
        }

        let path_len = read_u32(&mut reader)? as usize;
        if path_len == 0 || path_len > MAX_PATH_BYTES {
            return Err("El archivo SVRA contiene una ruta con una longitud inválida.".to_owned());
        }
        let mut path_bytes = vec![0_u8; path_len];
        reader.read_exact(&mut path_bytes).map_err(invalid_archive("nombre de entrada incompleto"))?;
        let raw_path = String::from_utf8(path_bytes)
            .map_err(|_| "El archivo SVRA contiene una ruta que no es UTF-8 válido.".to_owned())?;
        let relative_path = validate_relative_path(&raw_path)?;

        let comparison_key = raw_path.to_lowercase();
        if !seen_paths.insert(comparison_key) {
            return Err(format!("El archivo SVRA contiene una ruta duplicada: {raw_path}"));
        }

        let file_size = read_u64(&mut reader)?;
        let block_count = read_u32(&mut reader)?;
        let is_directory = kind[0] == 1;

        if is_directory && (file_size != 0 || block_count != 0) {
            return Err(format!("Metadatos inválidos para la carpeta {raw_path}."));
        }
        if !is_directory {
            let expected_blocks = file_size.div_ceil(BLOCK_SIZE as u64);
            if expected_blocks != block_count as u64 || block_count > MAX_BLOCKS_PER_FILE {
                return Err(format!("Cantidad de bloques inválida para {raw_path}."));
            }
        }

        let output_path = root.join(&relative_path);
        let is_selected = selected.map_or(true, |paths| paths.contains(&raw_path));
        if is_directory {
            if is_selected {
                ensure_safe_directory(&root, &relative_path)?;
            }
            progress(
                if declared_total_size > 0 {
                    (extracted_total as f64 / declared_total_size as f64).min(0.99) as f32
                } else {
                    (entry_index + 1) as f32 / entry_count.max(1) as f32
                },
                &format!("Creando carpeta {raw_path}"),
            );
            continue;
        }

        if !is_selected {
            let mut remaining = file_size;
            for _ in 0..block_count {
                let raw_len = read_u32(&mut reader)?;
                let stored_len = read_u32(&mut reader)?;
                let mut codec = [0_u8; 1];
                reader.read_exact(&mut codec).map_err(invalid_archive("codec incompleto"))?;
                let _checksum = read_u32(&mut reader)?;
                let expected_raw = remaining.min(BLOCK_SIZE as u64) as u32;
                if raw_len != expected_raw || stored_len == 0 || stored_len > BLOCK_SIZE as u32 {
                    return Err(format!("Tamaño de bloque inválido en {raw_path}."));
                }
                match codec[0] {
                    CODEC_RAW if stored_len == raw_len => {}
                    CODEC_LZ4 => {}
                    _ => return Err(format!("Codec inválido o desconocido en {raw_path}.")),
                }
                reader.seek(SeekFrom::Current(i64::from(stored_len)))
                    .map_err(invalid_archive("bloque incompleto"))?;
                if reader.stream_position().map_err(io_error("comprobando el bloque"))? > archive_length {
                    return Err(format!("El bloque de datos de {raw_path} está truncado."));
                }
                remaining -= raw_len as u64;
            }
            if remaining != 0 {
                return Err(format!("El archivo {raw_path} quedó incompleto."));
            }
            continue;
        }

        let parent = relative_path.parent().unwrap_or_else(|| Path::new(""));
        if !parent.as_os_str().is_empty() {
            ensure_safe_directory(&root, parent)?;
        }

        if fs::symlink_metadata(&output_path).is_ok() {
            return Err(format!(
                "El destino ya contiene un archivo con este nombre: {}",
                output_path.display()
            ));
        }

        let (temporary_file, temporary_path) = create_temporary_file(&output_path)?;
        let mut output = BufWriter::with_capacity(BLOCK_SIZE, temporary_file);
        let mut remaining = file_size;
        let mut file_result = Ok(());

        for _ in 0..block_count {
            let expected_raw = remaining.min(BLOCK_SIZE as u64) as u32;
            let raw_len = match read_u32(&mut reader) {
                Ok(value) => value,
                Err(error) => {
                    file_result = Err(error);
                    break;
                }
            };
            let stored_len = match read_u32(&mut reader) {
                Ok(value) => value,
                Err(error) => {
                    file_result = Err(error);
                    break;
                }
            };
            let mut codec = [0_u8; 1];
            if let Err(error) = reader.read_exact(&mut codec) {
                file_result = Err(format!("Bloque incompleto en {raw_path}: {error}"));
                break;
            }
            let checksum = match read_u32(&mut reader) {
                Ok(value) => value,
                Err(error) => {
                    file_result = Err(error);
                    break;
                }
            };

            if raw_len != expected_raw || stored_len == 0 || stored_len > BLOCK_SIZE as u32 {
                file_result = Err(format!("Tamaño de bloque inválido en {raw_path}."));
                break;
            }

            let mut payload = vec![0_u8; stored_len as usize];
            if let Err(error) = reader.read_exact(&mut payload) {
                file_result = Err(format!("Datos incompletos en {raw_path}: {error}"));
                break;
            }

            let decoded = match codec[0] {
                CODEC_RAW if stored_len == raw_len => payload,
                CODEC_LZ4 => {
                    let mut decoded = vec![0_u8; raw_len as usize];
                    match lz4_flex::block::decompress_into(&payload, &mut decoded) {
                        Ok(decoded_len) if decoded_len == raw_len as usize => decoded,
                        Ok(_) => {
                            file_result = Err(format!("El tamaño descomprimido no coincide en {raw_path}."));
                            break;
                        }
                        Err(error) => {
                            file_result = Err(format!("No se pudo descomprimir un bloque de {raw_path}: {error}"));
                            break;
                        }
                    }
                },
                CODEC_RAW => {
                    file_result = Err(format!("Bloque RAW inválido en {raw_path}."));
                    break;
                }
                _ => {
                    file_result = Err(format!("Método de compresión desconocido en {raw_path}."));
                    break;
                }
            };

            if decoded.len() != raw_len as usize || crc32fast::hash(&decoded) != checksum {
                file_result = Err(format!("La verificación de integridad falló en {raw_path}."));
                break;
            }

            if let Err(error) = output.write_all(&decoded) {
                file_result = Err(format!("No se pudo escribir {}: {error}", output_path.display()));
                break;
            }

            remaining -= raw_len as u64;
            extracted_total = extracted_total.saturating_add(raw_len as u64);
            let fraction = if declared_total_size > 0 {
                (extracted_total as f64 / declared_total_size as f64).min(0.99) as f32
            } else {
                (entry_index + 1) as f32 / entry_count.max(1) as f32
            };
            progress(fraction, &format!("Extrayendo {raw_path}"));
        }

        if file_result.is_ok() && remaining != 0 {
            file_result = Err(format!("El archivo {raw_path} quedó incompleto."));
        }

        if let Err(error) = file_result {
            drop(output);
            let _ = fs::remove_file(&temporary_path);
            return Err(error);
        }

        if let Err(error) = output.flush() {
            drop(output);
            let _ = fs::remove_file(&temporary_path);
            return Err(format!("No se pudo finalizar {}: {error}", output_path.display()));
        }
        drop(output);

        if let Err(error) = fs::rename(&temporary_path, &output_path) {
            let _ = fs::remove_file(&temporary_path);
            return Err(format!("No se pudo guardar {}: {error}", output_path.display()));
        }
    }

    if selected.is_none() && extracted_total != declared_total_size {
        return Err("El tamaño total del contenido no coincide con la cabecera SVRA.".to_owned());
    }

    let mut trailing = [0_u8; 1];
    if reader.read(&mut trailing).map_err(io_error("verificando el final del archivo"))? != 0 {
        return Err("El archivo SVRA contiene datos adicionales no reconocidos.".to_owned());
    }

    progress(1.0, "Extracción SVRA finalizada");
    Ok(())
}

fn collect_entries(
    inputs: &[PathBuf],
    destination: &Path,
) -> Result<(Vec<SourceEntry>, u64), String> {
    let target = normalized_absolute_path(destination);
    let mut entries = Vec::new();
    let mut used_names = HashSet::new();
    let mut total_size = 0_u64;

    for input in inputs {
        if !input.exists() {
            return Err(format!("No se encontró: {}", input.display()));
        }
        let absolute = normalized_absolute_path(input);
        if absolute == target || (input.is_dir() && target.starts_with(&absolute)) {
            return Err("Guarda el archivo SVRA fuera de los elementos que estás comprimiendo.".to_owned());
        }

        let metadata = fs::symlink_metadata(input)
            .map_err(|error| format!("No se pudo consultar {}: {error}", input.display()))?;
        if metadata.file_type().is_symlink() {
            continue;
        }

        if metadata.is_dir() {
            let parent = input.parent().unwrap_or_else(|| Path::new("."));
            for item in WalkDir::new(input).follow_links(false).sort_by_file_name() {
                let item = item.map_err(|error| format!("Error recorriendo una carpeta: {error}"))?;
                if item.file_type().is_symlink() {
                    continue;
                }

                let relative = item
                    .path()
                    .strip_prefix(parent)
                    .map_err(|error| format!("No se pudo preparar una ruta: {error}"))?;
                let raw_path = normalize_archive_path(relative);
                let archive_path = unique_archive_path(raw_path, &mut used_names);
                let is_directory = item.file_type().is_dir();
                let size = if is_directory {
                    0
                } else {
                    item.metadata().map(|meta| meta.len()).unwrap_or(0)
                };

                total_size = total_size.saturating_add(size);
                entries.push(SourceEntry {
                    source: item.path().to_path_buf(),
                    archive_path,
                    size,
                    is_directory,
                });
            }
        } else if metadata.is_file() {
            let raw_path = input
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "archivo".to_owned());
            let archive_path = unique_archive_path(raw_path, &mut used_names);
            total_size = total_size.saturating_add(metadata.len());
            entries.push(SourceEntry {
                source: input.clone(),
                archive_path,
                size: metadata.len(),
                is_directory: false,
            });
        }
    }

    entries.sort_by(|left, right| left.archive_path.cmp(&right.archive_path));

    // Windows paths are case-insensitive. Do not create an archive that would
    // contain a file used as the parent directory of another entry.
    let file_paths = entries
        .iter()
        .filter(|entry| !entry.is_directory)
        .map(|entry| entry.archive_path.to_lowercase())
        .collect::<HashSet<_>>();
    for entry in &entries {
        let mut parent = entry.archive_path.to_lowercase();
        while let Some(separator) = parent.rfind('/') {
            parent.truncate(separator);
            if file_paths.contains(&parent) {
                return Err(format!(
                    "La ruta {} necesita una carpeta llamada {}, pero ese nombre ya pertenece a un archivo.",
                    entry.archive_path, parent
                ));
            }
        }
    }

    Ok((entries, total_size))
}

fn normalize_archive_path(path: &Path) -> String {
    path.components()
        .filter_map(|component| match component {
            Component::Normal(value) => Some(value.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn unique_archive_path(path: String, used: &mut HashSet<String>) -> String {
    if used.insert(path.to_lowercase()) {
        return path;
    }

    let source = Path::new(&path);
    let parent = source.parent().filter(|value| !value.as_os_str().is_empty());
    let stem = source.file_stem().map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| "archivo".to_owned());
    let extension = source.extension()
        .map(|value| format!(".{}", value.to_string_lossy()))
        .unwrap_or_default();

    for index in 2.. {
        let name = format!("{stem} ({index}){extension}");
        let candidate = match parent {
            Some(parent) => parent.join(name).to_string_lossy().replace('\\', "/"),
            None => name,
        };
        if used.insert(candidate.to_lowercase()) {
            return candidate;
        }
    }
    path
}

fn validate_relative_path(raw: &str) -> Result<PathBuf, String> {
    if raw.is_empty()
        || raw.starts_with('/')
        || raw.contains('\\')
        || raw.contains(':')
        || raw.contains('\0')
    {
        return Err(format!("Ruta no segura dentro del archivo SVRA: {raw}"));
    }

    let mut result = PathBuf::new();
    for part in raw.split('/') {
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.ends_with('.')
            || part.ends_with(' ')
            || part.chars().any(|ch| ch.is_control() || "<>:\"|?*".contains(ch))
        {
            return Err(format!("Ruta no segura dentro del archivo SVRA: {raw}"));
        }

        let device_name = part.split('.').next().unwrap_or("").to_ascii_uppercase();
        let reserved = matches!(device_name.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (device_name.len() == 4
                && (device_name.starts_with("COM") || device_name.starts_with("LPT"))
                && device_name.as_bytes()[3].is_ascii_digit()
                && device_name.as_bytes()[3] != b'0');
        if reserved {
            return Err(format!("Nombre reservado por Windows dentro del archivo SVRA: {raw}"));
        }

        result.push(part);
    }

    if result.components().any(|component| !matches!(component, Component::Normal(_))) {
        return Err(format!("Ruta no segura dentro del archivo SVRA: {raw}"));
    }
    Ok(result)
}

fn ensure_safe_directory(root: &Path, relative: &Path) -> Result<(), String> {
    let mut current = root.to_path_buf();

    for component in relative.components() {
        let Component::Normal(part) = component else {
            return Err("Se bloqueó una ruta de carpeta no segura.".to_owned());
        };
        current.push(part);

        match fs::symlink_metadata(&current) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() || !metadata.is_dir() {
                    return Err(format!("Se bloqueó una carpeta que no es segura: {}", current.display()));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&current)
                    .map_err(|error| format!("No se pudo crear {}: {error}", current.display()))?;
            }
            Err(error) => {
                return Err(format!("No se pudo verificar {}: {error}", current.display()));
            }
        }
    }

    Ok(())
}

fn normalized_absolute_path(path: &Path) -> PathBuf {
    if let Ok(path) = path.canonicalize() {
        return path;
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path.file_name().unwrap_or_default();
    parent.canonicalize().unwrap_or_else(|_| parent.to_path_buf()).join(name)
}

fn create_temporary_file(destination: &Path) -> Result<(File, PathBuf), String> {
    let parent = destination.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|error| format!("No se pudo crear la carpeta de destino: {error}"))?;
    let name = destination.file_name().unwrap_or_default().to_string_lossy();

    for _ in 0..100 {
        let sequence = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temporary_path = parent.join(format!(
            ".{name}.svra-{}-{sequence}.tmp",
            std::process::id()
        ));
        match OpenOptions::new().write(true).create_new(true).open(&temporary_path) {
            Ok(file) => return Ok((file, temporary_path)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("No se pudo crear un archivo temporal: {error}")),
        }
    }

    Err("No se pudo reservar un nombre temporal para SVRA.".to_owned())
}

fn write_u16<W: Write>(writer: &mut W, value: u16) -> Result<(), String> {
    writer.write_all(&value.to_le_bytes()).map_err(io_error("escribiendo metadatos"))
}

fn write_u32<W: Write>(writer: &mut W, value: u32) -> Result<(), String> {
    writer.write_all(&value.to_le_bytes()).map_err(io_error("escribiendo metadatos"))
}

fn write_u64<W: Write>(writer: &mut W, value: u64) -> Result<(), String> {
    writer.write_all(&value.to_le_bytes()).map_err(io_error("escribiendo metadatos"))
}

fn read_u16<R: Read>(reader: &mut R) -> Result<u16, String> {
    let mut bytes = [0_u8; 2];
    reader.read_exact(&mut bytes).map_err(invalid_archive("metadatos incompletos"))?;
    Ok(u16::from_le_bytes(bytes))
}

fn read_u32<R: Read>(reader: &mut R) -> Result<u32, String> {
    let mut bytes = [0_u8; 4];
    reader.read_exact(&mut bytes).map_err(invalid_archive("metadatos incompletos"))?;
    Ok(u32::from_le_bytes(bytes))
}

fn read_u64<R: Read>(reader: &mut R) -> Result<u64, String> {
    let mut bytes = [0_u8; 8];
    reader.read_exact(&mut bytes).map_err(invalid_archive("metadatos incompletos"))?;
    Ok(u64::from_le_bytes(bytes))
}

fn io_error(context: &'static str) -> impl FnOnce(std::io::Error) -> String {
    move |error| format!("Error {context}: {error}")
}

fn invalid_archive(context: &'static str) -> impl FnOnce(std::io::Error) -> String {
    move |error| format!("Archivo SVRA inválido ({context}): {error}")
}

#[cfg(test)]
mod tests {
    use super::{create_archive, extract_archive, unique_archive_path, validate_relative_path, MAGIC};
    use std::{fs, path::Path};

    #[test]
    fn svra_round_trip_restores_nested_and_empty_files() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let source = temporary.path().join("project");
        fs::create_dir_all(source.join("nested")).expect("create source tree");
        fs::write(source.join("readme.txt"), b"SilverArchive container").expect("write text");
        fs::write(source.join("nested").join("data.bin"), vec![42_u8; 80_000]).expect("write binary");
        fs::write(source.join("empty.dat"), b"").expect("write empty");

        let archive = temporary.path().join("project.svra");
        let output = temporary.path().join("restored");

        create_archive(&[source], &archive, |_, _| {}).expect("create SVRA");
        let signature = fs::read(&archive).expect("read archive");
        assert_eq!(&signature[..4], MAGIC);

        extract_archive(&archive, &output, |_, _| {}).expect("extract SVRA");
        assert_eq!(
            fs::read(output.join("project").join("readme.txt")).expect("read restored text"),
            b"SilverArchive container"
        );
        assert_eq!(
            fs::read(output.join("project").join("nested").join("data.bin")).expect("read restored binary"),
            vec![42_u8; 80_000]
        );
        assert_eq!(
            fs::read(output.join("project").join("empty.dat")).expect("read restored empty"),
            Vec::<u8>::new()
        );
    }

    #[test]
    fn archive_index_can_be_read_without_extracting_files() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let source = temporary.path().join("bundle");
        fs::create_dir_all(source.join("nested")).expect("create nested folder");
        fs::write(source.join("nested").join("hello.txt"), b"index test").expect("write data");
        let archive = temporary.path().join("bundle.svra");

        create_archive(&[source], &archive, |_, _| {}).expect("create archive");
        let entries = super::list_entries(&archive).expect("read SVRA index");

        assert!(entries.iter().any(|entry| entry.path == "bundle" && entry.is_directory));
        let file = entries.iter().find(|entry| entry.path == "bundle/nested/hello.txt").expect("indexed file");
        assert_eq!(file.size, 10);
        assert!(file.packed_size > 0);
    }

    #[test]
    fn selected_extraction_skips_other_files() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let source = temporary.path().join("bundle");
        fs::create_dir_all(source.join("nested")).expect("create nested folder");
        fs::write(source.join("keep.txt"), b"keep this").expect("write keep file");
        fs::write(source.join("nested").join("skip.txt"), b"skip this").expect("write skipped file");

        let archive = temporary.path().join("bundle.svra");
        let destination = temporary.path().join("selected");
        create_archive(&[source], &archive, |_, _| {}).expect("create archive");

        super::extract_selected(
            &archive,
            &destination,
            &["bundle/keep.txt".to_owned()],
            |_, _| {},
        ).expect("extract selected file");

        assert_eq!(fs::read(destination.join("bundle").join("keep.txt")).expect("read kept file"), b"keep this");
        assert!(!destination.join("bundle").join("nested").join("skip.txt").exists());
    }

    #[test]
    fn index_reader_rejects_truncated_block_payloads() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let source = temporary.path().join("payload.bin");
        let archive = temporary.path().join("payload.svra");

        fs::write(&source, vec![3_u8; 40_000]).expect("write source");
        create_archive(&[source], &archive, |_, _| {}).expect("create SVRA");

        let file = fs::OpenOptions::new().write(true).open(&archive).expect("open archive");
        let length = file.metadata().expect("archive metadata").len();
        file.set_len(length - 1).expect("truncate archive");
        drop(file);

        assert!(super::list_entries(&archive).is_err());
    }

    #[test]
    fn archive_names_are_unique_without_case_sensitivity() {
        let mut used = std::collections::HashSet::new();
        assert_eq!(unique_archive_path("Photo.png".to_owned(), &mut used), "Photo.png");
        assert_eq!(unique_archive_path("photo.png".to_owned(), &mut used), "photo (2).png");
    }

    #[test]
    fn svras_reject_paths_that_escape_the_destination() {
        for unsafe_path in ["../outside.txt", "/rooted.txt", "C:/windows.txt", "folder\\..\\escape.txt"] {
            assert!(validate_relative_path(unsafe_path).is_err(), "{unsafe_path}");
        }
        assert!(validate_relative_path("folder/sub/file.txt").is_ok());
    }

    #[test]
    fn svras_detect_corrupted_payloads() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let source = temporary.path().join("payload.bin");
        let archive = temporary.path().join("payload.svra");
        let output = temporary.path().join("broken-out");

        fs::write(&source, vec![7_u8; 16_384]).expect("write source");
        create_archive(&[source], &archive, |_, _| {}).expect("create SVRA");

        let mut bytes = fs::read(&archive).expect("read SVRA");
        let needle = vec![7_u8; 16_384];
        if let Some(position) = bytes.windows(needle.len()).position(|window| window == needle) {
            bytes[position] ^= 0xff;
        } else {
            // LZ4 may encode the repeated input; corrupt the final payload byte instead.
            let last = bytes.len() - 1;
            bytes[last] ^= 0xff;
        }
        fs::write(&archive, bytes).expect("write corrupted SVRA");

        assert!(extract_archive(&archive, &output, |_, _| {}).is_err());
        assert!(Path::new(&output).exists());
    }
}
