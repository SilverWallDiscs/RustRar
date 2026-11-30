use std::{
    collections::HashSet,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
};

use walkdir::WalkDir;
use zip::{
    write::SimpleFileOptions,
    CompressionMethod,
    ZipArchive,
    ZipWriter,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveFormat {
    Rrar,
    Zip,
    SevenZip,
}

impl ArchiveFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Rrar => "rrar",
            Self::Zip => "zip",
            Self::SevenZip => "7z",
        }
    }
}

#[derive(Debug)]
struct ArchiveItem {
    source: PathBuf,
    archive_name: String,
    is_directory: bool,
    size: u64,
}

pub fn create_archive<F>(
    inputs: &[PathBuf],
    destination: &Path,
    format: ArchiveFormat,
    compression_level: u8,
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

    match format {
        ArchiveFormat::Rrar => crate::rrar::create_archive(inputs, destination, |value, message| {
            progress(value, message);
        }),
        ArchiveFormat::Zip => create_zip(inputs, destination, compression_level, &mut progress),
        ArchiveFormat::SevenZip => {
            if inputs.len() != 1 {
                return Err("Para crear un archivo 7Z selecciona un único archivo o una única carpeta. Usa ZIP para combinar varios elementos.".to_owned());
            }

            let source = &inputs[0];
            let source_path = normalized_absolute_path(source);
            let destination_path = normalized_absolute_path(destination);
            if source_path == destination_path
                || (source.is_dir() && destination_path.starts_with(&source_path))
            {
                return Err("Guarda el archivo 7Z fuera del origen seleccionado para evitar sobrescribirlo o incluir el propio comprimido.".to_owned());
            }

            progress(0.03, "Preparando motor 7Z");
            sevenz_rust2::compress_to_path(source, destination)
                .map_err(|error| format!("No se pudo crear el archivo 7Z: {error}"))?;
            progress(1.0, "Compresión finalizada");
            Ok(())
        }
    }
}

fn create_zip<F>(
    inputs: &[PathBuf],
    destination: &Path,
    compression_level: u8,
    progress: &mut F,
) -> Result<(), String>
where
    F: FnMut(f32, &str),
{
    progress(0.02, "Analizando archivos");
    let (items, total_bytes) = collect_items(inputs)?;
    if items.is_empty() {
        return Err("No hay archivos compatibles para comprimir.".to_owned());
    }

    let target = normalized_absolute_path(destination);
    if inputs
        .iter()
        .any(|input| normalized_absolute_path(input) == target)
    {
        return Err("El archivo de destino no puede ser el mismo que uno de los archivos de origen.".to_owned());
    }

    let file = File::create(destination)
        .map_err(|error| format!("No se pudo crear el ZIP: {error}"))?;
    let mut writer = ZipWriter::new(file);

    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(i64::from(compression_level.clamp(1, 9))));

    let mut completed_bytes = 0_u64;
    let mut buffer = vec![0_u8; 256 * 1024];

    for (index, item) in items.iter().enumerate() {
        if normalized_absolute_path(&item.source) == target {
            continue;
        }

        if item.is_directory {
            let directory_name = format!("{}/", item.archive_name.trim_end_matches('/'));
            writer
                .add_directory(directory_name, options)
                .map_err(|error| format!("No se pudo añadir una carpeta al ZIP: {error}"))?;
        } else {
            writer
                .start_file(&item.archive_name, options)
                .map_err(|error| format!("No se pudo añadir un archivo al ZIP: {error}"))?;

            let mut source = File::open(&item.source)
                .map_err(|error| format!("No se pudo leer {}: {error}", item.source.display()))?;

            loop {
                let read = source
                    .read(&mut buffer)
                    .map_err(|error| format!("Error leyendo {}: {error}", item.source.display()))?;
                if read == 0 {
                    break;
                }

                writer
                    .write_all(&buffer[..read])
                    .map_err(|error| format!("Error escribiendo el ZIP: {error}"))?;
                completed_bytes = completed_bytes.saturating_add(read as u64);

                let fraction = if total_bytes > 0 {
                    (completed_bytes as f64 / total_bytes as f64).min(0.99) as f32
                } else {
                    ((index + 1) as f32 / items.len() as f32).min(0.99)
                };
                progress(fraction, &format!("Comprimiendo {}", item.archive_name));
            }
        }

        if item.is_directory || item.size == 0 {
            let fraction = if total_bytes > 0 {
                (completed_bytes as f64 / total_bytes as f64).min(0.99) as f32
            } else {
                ((index + 1) as f32 / items.len() as f32).min(0.99)
            };
            progress(fraction, &format!("Procesando {}", item.archive_name));
        }
    }

    writer
        .finish()
        .map_err(|error| format!("No se pudo finalizar el ZIP: {error}"))?;
    progress(1.0, "Compresión finalizada");
    Ok(())
}

fn collect_items(inputs: &[PathBuf]) -> Result<(Vec<ArchiveItem>, u64), String> {
    let mut items = Vec::new();
    let mut names = HashSet::new();
    let mut total_bytes = 0_u64;

    for input in inputs {
        if !input.exists() {
            return Err(format!("No se encontró: {}", input.display()));
        }

        let metadata = fs::symlink_metadata(input)
            .map_err(|error| format!("No se pudo consultar {}: {error}", input.display()))?;
        if metadata.file_type().is_symlink() {
            continue;
        }

        if metadata.is_dir() {
            let parent = input.parent().unwrap_or_else(|| Path::new("."));
            for entry in WalkDir::new(input).follow_links(false).sort_by_file_name() {
                let entry = entry.map_err(|error| format!("Error recorriendo una carpeta: {error}"))?;
                if entry.file_type().is_symlink() {
                    continue;
                }

                let relative = entry
                    .path()
                    .strip_prefix(parent)
                    .map_err(|error| format!("No se pudo crear una ruta relativa: {error}"))?;
                let raw_name = normalize_archive_name(relative);
                let archive_name = unique_name(raw_name, &mut names);
                let is_directory = entry.file_type().is_dir();
                let size = if is_directory {
                    0
                } else {
                    entry.metadata().map(|meta| meta.len()).unwrap_or(0)
                };

                total_bytes = total_bytes.saturating_add(size);
                items.push(ArchiveItem {
                    source: entry.path().to_path_buf(),
                    archive_name,
                    is_directory,
                    size,
                });
            }
        } else if metadata.is_file() {
            let raw_name = input
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "archivo".to_owned());
            let archive_name = unique_name(raw_name, &mut names);
            total_bytes = total_bytes.saturating_add(metadata.len());
            items.push(ArchiveItem {
                source: input.clone(),
                archive_name,
                is_directory: false,
                size: metadata.len(),
            });
        }
    }

    items.sort_by(|left, right| left.archive_name.cmp(&right.archive_name));
    Ok((items, total_bytes))
}

fn normalize_archive_name(path: &Path) -> String {
    path.components()
        .filter_map(|component| match component {
            std::path::Component::Normal(value) => Some(value.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn unique_name(name: String, used: &mut HashSet<String>) -> String {
    if used.insert(name.clone()) {
        return name;
    }

    let path = Path::new(&name);
    let parent = path.parent().filter(|parent| !parent.as_os_str().is_empty());
    let stem = path
        .file_stem()
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| "archivo".to_owned());
    let extension = path
        .extension()
        .map(|value| format!(".{}", value.to_string_lossy()))
        .unwrap_or_default();

    for index in 2.. {
        let candidate_name = format!("{stem} ({index}){extension}");
        let candidate = match parent {
            Some(parent) => parent.join(candidate_name).to_string_lossy().replace('\\', "/"),
            None => candidate_name,
        };
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }

    name
}

fn normalized_absolute_path(path: &Path) -> PathBuf {
    if let Ok(path) = path.canonicalize() {
        return path;
    }

    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path.file_name().unwrap_or_default();
    parent
        .canonicalize()
        .unwrap_or_else(|_| parent.to_path_buf())
        .join(name)
}

pub fn extract_archive<F>(
    archive_path: &Path,
    destination: &Path,
    mut progress: F,
) -> Result<(), String>
where
    F: FnMut(f32, &str),
{
    if !archive_path.is_file() {
        return Err("Selecciona un archivo comprimido válido.".to_owned());
    }

    fs::create_dir_all(destination)
        .map_err(|error| format!("No se pudo crear la carpeta de extracción: {error}"))?;

    let extension = archive_path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    match extension.as_str() {
        "rrar" => crate::rrar::extract_archive(archive_path, destination, |value, message| {
            progress(value, message);
        }),
        "zip" => extract_zip(archive_path, destination, &mut progress),
        "7z" => {
            progress(0.03, "Extrayendo archivo 7Z");
            sevenz_rust2::decompress_file(archive_path, destination)
                .map_err(|error| format!("No se pudo extraer el archivo 7Z: {error}"))?;
            progress(1.0, "Extracción finalizada");
            Ok(())
        }
        _ => extract_with_external_7zip(archive_path, destination, &mut progress),
    }
}

fn extract_zip<F>(
    archive_path: &Path,
    destination: &Path,
    progress: &mut F,
) -> Result<(), String>
where
    F: FnMut(f32, &str),
{
    let file = File::open(archive_path)
        .map_err(|error| format!("No se pudo abrir el ZIP: {error}"))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|error| format!("El ZIP no es válido o está dañado: {error}"))?;

    let mut total_bytes = 0_u64;
    for index in 0..archive.len() {
        let entry = archive
            .by_index(index)
            .map_err(|error| format!("No se pudo leer el índice del ZIP: {error}"))?;
        total_bytes = total_bytes.saturating_add(entry.size());
    }

    let entry_count = archive.len().max(1);
    let mut completed_bytes = 0_u64;
    let mut buffer = vec![0_u8; 256 * 1024];

    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|error| format!("No se pudo leer una entrada del ZIP: {error}"))?;

        let relative_path = entry
            .enclosed_name()
            .ok_or_else(|| format!("Se bloqueó una ruta insegura dentro del ZIP: {}", entry.name()))?;

        // Do not recreate symbolic links from untrusted archives.
        if entry
            .unix_mode()
            .is_some_and(|mode| mode & 0o170000 == 0o120000)
        {
            continue;
        }

        let output_path = destination.join(relative_path);
        if entry.is_dir() {
            fs::create_dir_all(&output_path)
                .map_err(|error| format!("No se pudo crear una carpeta: {error}"))?;
            progress(
                (index + 1) as f32 / entry_count as f32,
                &format!("Creando {}", entry.name()),
            );
            continue;
        }

        if let Some(parent) = output_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("No se pudo crear una carpeta: {error}"))?;
        }

        let mut output = File::create(&output_path)
            .map_err(|error| format!("No se pudo escribir {}: {error}", output_path.display()))?;

        loop {
            let read = entry
                .read(&mut buffer)
                .map_err(|error| format!("Error extrayendo {}: {error}", entry.name()))?;
            if read == 0 {
                break;
            }

            output
                .write_all(&buffer[..read])
                .map_err(|error| format!("Error escribiendo {}: {error}", output_path.display()))?;
            completed_bytes = completed_bytes.saturating_add(read as u64);

            let fraction = if total_bytes > 0 {
                (completed_bytes as f64 / total_bytes as f64).min(0.99) as f32
            } else {
                ((index + 1) as f32 / entry_count as f32).min(0.99)
            };
            progress(fraction, &format!("Extrayendo {}", entry.name()));
        }
    }

    progress(1.0, "Extracción finalizada");
    Ok(())
}

fn extract_with_external_7zip<F>(
    archive_path: &Path,
    destination: &Path,
    progress: &mut F,
) -> Result<(), String>
where
    F: FnMut(f32, &str),
{
    let executable = find_7zip_executable().ok_or_else(|| {
        format!(
            "El formato .{} necesita 7-Zip instalado. Instálalo y asegúrate de que 7z.exe esté en PATH.",
            archive_path.extension().and_then(|value| value.to_str()).unwrap_or("desconocido")
        )
    })?;

    progress(0.05, "Iniciando motor externo 7-Zip");
    let output = Command::new(&executable)
        .arg("x")
        .arg("-y")
        .arg(format!("-o{}", destination.display()))
        .arg(archive_path)
        .output()
        .map_err(|error| format!("No se pudo iniciar 7-Zip: {error}"))?;

    if !output.status.success() {
        let details = String::from_utf8_lossy(&output.stderr);
        let fallback = String::from_utf8_lossy(&output.stdout);
        let message = if !details.trim().is_empty() {
            details.trim()
        } else {
            fallback.trim()
        };
        return Err(format!("7-Zip no pudo extraer el archivo: {message}"));
    }

    progress(1.0, "Extracción finalizada");
    Ok(())
}

fn find_7zip_executable() -> Option<PathBuf> {
    let mut candidates = Vec::new();

    if let Some(program_files) = std::env::var_os("ProgramFiles") {
        candidates.push(PathBuf::from(program_files).join("7-Zip").join("7z.exe"));
    }
    if let Some(program_files_x86) = std::env::var_os("ProgramFiles(x86)") {
        candidates.push(PathBuf::from(program_files_x86).join("7-Zip").join("7z.exe"));
    }

    for candidate in candidates {
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    for program in ["7z", "7zz", "7za"] {
        if Command::new(program).arg("-h").output().is_ok() {
            return Some(PathBuf::from(program));
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::{
        create_archive, extract_archive, normalize_archive_name, unique_name, ArchiveFormat,
    };
    use std::{collections::HashSet, fs, path::Path};

    #[test]
    fn archive_names_use_forward_slashes() {
        assert_eq!(normalize_archive_name(Path::new("folder/file.txt")), "folder/file.txt");
    }

    #[test]
    fn duplicate_names_get_a_suffix() {
        let mut names = HashSet::new();
        assert_eq!(unique_name("photo.png".to_owned(), &mut names), "photo.png");
        assert_eq!(unique_name("photo.png".to_owned(), &mut names), "photo (2).png");
    }

    #[test]
    fn zip_archive_round_trip_preserves_file_contents() {
        let temporary = tempfile::tempdir().expect("temporary directory");
        let source = temporary.path().join("hello.txt");
        let archive = temporary.path().join("hello.zip");
        let destination = temporary.path().join("extracted");

        fs::write(&source, b"RustRar test payload").expect("write source");
        create_archive(
            std::slice::from_ref(&source),
            &archive,
            ArchiveFormat::Zip,
            6,
            |_, _| {},
        )
        .expect("create ZIP");

        extract_archive(&archive, &destination, |_, _| {}).expect("extract ZIP");
        let restored = fs::read(destination.join("hello.txt")).expect("read extracted file");
        assert_eq!(restored, b"RustRar test payload");
    }
}
