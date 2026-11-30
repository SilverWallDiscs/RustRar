#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod archive;
mod rrar;

use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    thread,
    time::Duration,
};

use archive::ArchiveFormat;
use eframe::egui::{self, Align, Color32, Layout, RichText, Stroke};

const BG: Color32 = Color32::from_rgb(11, 13, 17);
const PANEL: Color32 = Color32::from_rgb(17, 20, 27);
const PANEL_RAISED: Color32 = Color32::from_rgb(23, 27, 36);
const BORDER: Color32 = Color32::from_rgb(39, 45, 58);
const TEXT: Color32 = Color32::from_rgb(232, 235, 242);
const MUTED: Color32 = Color32::from_rgb(137, 146, 163);
const ACCENT: Color32 = Color32::from_rgb(160, 147, 255);
const SUCCESS: Color32 = Color32::from_rgb(111, 209, 164);
const ERROR: Color32 = Color32::from_rgb(255, 125, 135);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CompressionProfile {
    Fast,
    Balanced,
    Maximum,
}

impl CompressionProfile {
    fn zip_level(self) -> u8 {
        match self {
            Self::Fast => 1,
            Self::Balanced => 6,
            Self::Maximum => 9,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Fast => "Rápido",
            Self::Balanced => "Equilibrado",
            Self::Maximum => "Máximo",
        }
    }
}

enum UiEvent {
    Progress { value: f32, message: String },
    Done { success: bool, message: String },
}

struct RustRarApp {
    files: Vec<PathBuf>,
    format: ArchiveFormat,
    profile: CompressionProfile,
    receiver: Option<Receiver<UiEvent>>,
    working: bool,
    progress: f32,
    operation_message: String,
    status_message: String,
    last_result: Option<(bool, String)>,
}

impl Default for RustRarApp {
    fn default() -> Self {
        Self {
            files: Vec::new(),
            format: ArchiveFormat::Rrar,
            profile: CompressionProfile::Balanced,
            receiver: None,
            working: false,
            progress: 0.0,
            operation_message: "Listo para trabajar".to_owned(),
            status_message: "Añade archivos para comenzar".to_owned(),
            last_result: None,
        }
    }
}

impl RustRarApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        apply_theme(&cc.egui_ctx);
        Self::default()
    }

    fn add_paths(&mut self, paths: Vec<PathBuf>) {
        let mut added = 0;
        for path in paths {
            if path.exists() && !self.files.contains(&path) {
                self.files.push(path);
                added += 1;
            }
        }

        if added > 0 {
            self.status_message = format!(
                "{} elemento(s) añadido(s) a la lista",
                added
            );
            self.last_result = None;
        }
    }

    fn pick_files(&mut self) {
        if let Some(paths) = rfd::FileDialog::new().pick_files() {
            self.add_paths(paths);
        }
    }

    fn pick_folder(&mut self) {
        if let Some(path) = rfd::FileDialog::new().pick_folder() {
            self.add_paths(vec![path]);
        }
    }

    fn start_create(&mut self) {
        if self.working || self.files.is_empty() {
            return;
        }

        if self.format == ArchiveFormat::SevenZip && self.files.len() > 1 {
            self.status_message =
                "Para 7Z selecciona un solo archivo o carpeta; usa RRAR o ZIP para combinar varios.".to_owned();
            return;
        }

        let format = self.format;
        let profile = self.profile;
        let inputs = self.files.clone();
        let extension = format.extension();
        let suggested_name = format!("Nuevo comprimido.{extension}");

        let filter_name = match format {
            ArchiveFormat::Rrar => "Archivo RustRar",
            ArchiveFormat::Zip => "Archivo ZIP",
            ArchiveFormat::SevenZip => "Archivo 7Z",
        };
        let dialog = rfd::FileDialog::new()
            .set_file_name(&suggested_name)
            .add_filter(filter_name, &[extension]);

        let Some(mut destination) = dialog.save_file() else {
            return;
        };

        if destination.extension().is_none() {
            destination.set_extension(extension);
        }

        self.last_result = None;
        self.spawn_task(move |tx| {
            let progress_tx = tx.clone();
            archive::create_archive(
                &inputs,
                &destination,
                format,
                profile.zip_level(),
                |value, message| {
                    let _ = progress_tx.send(UiEvent::Progress {
                        value,
                        message: message.to_owned(),
                    });
                },
            )
            .map(|_| format!("Comprimido creado: {}", destination.display()))
        });
    }

    fn start_extract(&mut self) {
        if self.working {
            return;
        }

        let dialog = rfd::FileDialog::new().add_filter(
            "Archivos comprimidos",
            &["rrar", "zip", "7z", "rar", "tar", "gz", "bz2", "xz", "cab", "iso"],
        );
        let Some(archive_path) = dialog.pick_file() else {
            return;
        };

        let mut destination_dialog = rfd::FileDialog::new();
        if let Some(parent) = archive_path.parent() {
            destination_dialog = destination_dialog.set_directory(parent);
        }
        let Some(destination) = destination_dialog.pick_folder() else {
            return;
        };

        self.last_result = None;
        self.spawn_task(move |tx| {
            let progress_tx = tx.clone();
            archive::extract_archive(&archive_path, &destination, |value, message| {
                let _ = progress_tx.send(UiEvent::Progress {
                    value,
                    message: message.to_owned(),
                });
            })
            .map(|_| format!("Contenido extraído en: {}", destination.display()))
        });
    }

    fn spawn_task<F>(&mut self, task: F)
    where
        F: FnOnce(Sender<UiEvent>) -> Result<String, String> + Send + 'static,
    {
        let (tx, rx) = mpsc::channel();
        self.receiver = Some(rx);
        self.working = true;
        self.progress = 0.0;
        self.operation_message = "Iniciando operación...".to_owned();
        self.status_message = "Operación en curso".to_owned();

        thread::spawn(move || {
            let worker_tx = tx.clone();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| task(worker_tx)))
                .unwrap_or_else(|_| Err("La operación terminó inesperadamente.".to_owned()));

            let (success, message) = match result {
                Ok(message) => (true, message),
                Err(message) => (false, message),
            };
            let _ = tx.send(UiEvent::Done { success, message });
        });
    }

    fn poll_events(&mut self) {
        let mut clear_receiver = false;

        if let Some(receiver) = self.receiver.as_ref() {
            loop {
                match receiver.try_recv() {
                    Ok(UiEvent::Progress { value, message }) => {
                        self.progress = value.clamp(0.0, 1.0);
                        self.operation_message = message;
                    }
                    Ok(UiEvent::Done { success, message }) => {
                        self.working = false;
                        self.progress = if success { 1.0 } else { self.progress };
                        self.status_message = message.clone();
                        self.last_result = Some((success, message));
                        clear_receiver = true;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.working = false;
                        self.status_message = "La tarea se cerró antes de terminar.".to_owned();
                        clear_receiver = true;
                        break;
                    }
                }
            }
        }

        if clear_receiver {
            self.receiver = None;
        }
    }

    fn total_selected_size(&self) -> u64 {
        self.files
            .iter()
            .filter_map(|path| std::fs::metadata(path).ok())
            .filter(|metadata| metadata.is_file())
            .map(|metadata| metadata.len())
            .sum()
    }
}

impl eframe::App for RustRarApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_events();

        let dropped_files = ctx.input(|input| input.raw.dropped_files.clone());
        let dropped_paths = dropped_files
            .into_iter()
            .filter_map(|file| file.path)
            .collect::<Vec<_>>();
        if !dropped_paths.is_empty() && !self.working {
            self.add_paths(dropped_paths);
        }

        let mut request_add_files = false;
        let mut request_add_folder = false;
        let mut request_create = false;
        let mut request_extract = false;
        let mut clear_files = false;
        let mut remove_index = None;

        egui::TopBottomPanel::top("header")
            .frame(egui::Frame::new().fill(PANEL).inner_margin(egui::Margin::same(16)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("⬡")
                            .size(27.0)
                            .color(ACCENT)
                            .strong(),
                    );
                    ui.vertical(|ui| {
                        ui.label(RichText::new("RustRar").size(20.0).strong().color(TEXT));
                        ui.label(
                            RichText::new("ARCHIVE MANAGER")
                                .size(9.0)
                                .strong()
                                .color(MUTED),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new("OBSIDIAN  ·  v0.1.0")
                                .size(10.0)
                                .color(MUTED),
                        );
                        ui.add_space(8.0);
                        ui.label(RichText::new("●").color(if self.working { ACCENT } else { SUCCESS }));
                        ui.label(
                            RichText::new(if self.working { "Procesando" } else { "En reposo" })
                                .size(11.0)
                                .color(MUTED),
                        );
                    });
                });
            });

        egui::SidePanel::left("sidebar")
            .exact_width(224.0)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(BG)
                    .inner_margin(egui::Margin {
                        left: 16,
                        right: 16,
                        top: 20,
                        bottom: 16,
                    }),
            )
            .show(ctx, |ui| {
                ui.label(
                    RichText::new("OPERACIONES")
                        .size(10.0)
                        .strong()
                        .color(MUTED),
                );
                ui.add_space(10.0);

                let create_button = egui::Button::new(
                    RichText::new("＋   Crear comprimido").color(TEXT).strong(),
                )
                .fill(PANEL_RAISED)
                .stroke(Stroke::new(1.0, BORDER))
                .corner_radius(egui::CornerRadius::same(9));
                if ui
                    .add_enabled(!self.working && !self.files.is_empty(), create_button)
                    .clicked()
                {
                    request_create = true;
                }

                ui.add_space(8.0);
                let extract_button = egui::Button::new(
                    RichText::new("⇩   Extraer archivo").color(TEXT),
                )
                .fill(PANEL)
                .stroke(Stroke::new(1.0, BORDER))
                .corner_radius(egui::CornerRadius::same(9));
                if ui
                    .add_enabled(!self.working, extract_button)
                    .clicked()
                {
                    request_extract = true;
                }

                ui.add_space(26.0);
                ui.label(
                    RichText::new("FORMATO DE SALIDA")
                        .size(10.0)
                        .strong()
                        .color(MUTED),
                );
                ui.add_space(8.0);
                egui::Frame::new()
                    .fill(PANEL)
                    .stroke(Stroke::new(1.0, BORDER))
                    .corner_radius(egui::CornerRadius::same(10))
                    .inner_margin(10.0)
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.selectable_value(&mut self.format, ArchiveFormat::Rrar, "RRAR  ·  Nativo");
                            ui.selectable_value(&mut self.format, ArchiveFormat::Zip, "ZIP");
                            ui.selectable_value(&mut self.format, ArchiveFormat::SevenZip, "7Z");
                        });
                        ui.add_space(5.0);
                        ui.label(
                            RichText::new(match self.format {
                                ArchiveFormat::Rrar => "Formato propio · LZ4 por bloques",
                                ArchiveFormat::Zip => "Compatibilidad amplia · Deflate",
                                ArchiveFormat::SevenZip => "LZMA/LZMA2 · Un origen por archivo",
                            })
                            .size(10.0)
                            .color(MUTED),
                        );
                    });

                ui.add_space(20.0);
                ui.label(
                    RichText::new("PERFIL DE COMPRESIÓN")
                        .size(10.0)
                        .strong()
                        .color(MUTED),
                );
                ui.add_space(8.0);
                if self.format == ArchiveFormat::Rrar {
                    ui.label(
                        RichText::new("LZ4 rápido · bloques independientes de 1 MiB")
                            .size(11.0)
                            .strong()
                            .color(ACCENT),
                    );
                    ui.label(
                        RichText::new("Los bloques poco compresibles se guardan sin comprimir para evitar que crezcan.")
                            .size(10.0)
                            .color(MUTED),
                    );
                } else {
                    for profile in [
                        CompressionProfile::Fast,
                        CompressionProfile::Balanced,
                        CompressionProfile::Maximum,
                    ] {
                        ui.selectable_value(
                            &mut self.profile,
                            profile,
                            match profile {
                                CompressionProfile::Fast => "Rápido",
                                CompressionProfile::Balanced => "Equilibrado",
                                CompressionProfile::Maximum => "Máximo",
                            },
                        );
                    }
                    ui.add_space(5.0);
                    ui.label(
                        RichText::new("El perfil ajusta ZIP. 7Z usa los valores predeterminados de su motor.")
                            .size(10.0)
                            .color(MUTED),
                    );
                }

                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new("RRAR propio · ZIP y 7Z compatibles")
                            .size(10.0)
                            .color(SUCCESS),
                    );
                    ui.label(
                        RichText::new("RAR: extracción opcional con 7-Zip instalado")
                            .size(10.0)
                            .color(MUTED),
                    );
                    ui.separator();
                    ui.label(
                        RichText::new("HECHO PARA WINDOWS")
                            .size(9.0)
                            .strong()
                            .color(MUTED),
                    );
                });
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin::same(24)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.heading(RichText::new("Tus archivos").size(25.0).color(TEXT));
                        ui.label(
                            RichText::new("Prepara, comprime y extrae desde un solo lugar.")
                                .size(12.0)
                                .color(MUTED),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let add_folder = egui::Button::new("＋ Carpeta")
                            .fill(PANEL)
                            .stroke(Stroke::new(1.0, BORDER))
                            .corner_radius(egui::CornerRadius::same(8));
                        if ui
                            .add_enabled(!self.working, add_folder)
                            .clicked()
                        {
                            request_add_folder = true;
                        }

                        let add_files = egui::Button::new("＋ Archivos")
                            .fill(ACCENT)
                            .stroke(Stroke::new(1.0, ACCENT))
                            .corner_radius(egui::CornerRadius::same(8));
                        if ui
                            .add_enabled(!self.working, add_files)
                            .clicked()
                        {
                            request_add_files = true;
                        }
                    });
                });

                ui.add_space(20.0);

                if self.files.is_empty() {
                    egui::Frame::new()
                        .fill(PANEL)
                        .stroke(Stroke::new(1.0, BORDER))
                        .corner_radius(egui::CornerRadius::same(16))
                        .inner_margin(egui::Margin::same(28))
                        .show(ui, |ui| {
                            ui.set_min_height(260.0);
                            ui.vertical_centered(|ui| {
                                ui.add_space(28.0);
                                ui.label(
                                    RichText::new("⇧")
                                        .size(42.0)
                                        .color(ACCENT)
                                        .strong(),
                                );
                                ui.add_space(8.0);
                                ui.label(
                                    RichText::new("Arrastra tus archivos aquí")
                                        .size(20.0)
                                        .strong()
                                        .color(TEXT),
                                );
                                ui.label(
                                    RichText::new("o selecciónalos desde tu equipo")
                                        .size(12.0)
                                        .color(MUTED),
                                );
                                ui.add_space(18.0);
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("Seleccionar archivos").color(TEXT),
                                        )
                                        .fill(PANEL_RAISED)
                                        .stroke(Stroke::new(1.0, BORDER))
                                        .corner_radius(egui::CornerRadius::same(8)),
                                    )
                                    .clicked()
                                {
                                    request_add_files = true;
                                }
                                ui.add_space(20.0);
                                ui.label(
                                    RichText::new("RRAR  ·  ZIP  ·  7Z  ·  RAR*  ·  y más")
                                        .size(10.0)
                                        .color(MUTED),
                                );
                                ui.label(
                                    RichText::new("* RAR y otros formatos requieren 7-Zip instalado.")
                                        .size(10.0)
                                        .color(MUTED),
                                );
                            });
                        });
                } else {
                    egui::Frame::new()
                        .fill(PANEL)
                        .stroke(Stroke::new(1.0, BORDER))
                        .corner_radius(egui::CornerRadius::same(12))
                        .inner_margin(egui::Margin::same(12))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!("ELEMENTOS SELECCIONADOS  ·  {}", self.files.len()))
                                        .size(10.0)
                                        .strong()
                                        .color(MUTED),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.small_button("Limpiar lista").clicked() && !self.working {
                                        clear_files = true;
                                    }
                                    ui.label(
                                        RichText::new(format_bytes(self.total_selected_size()))
                                            .size(10.0)
                                            .color(MUTED),
                                    );
                                });
                            });
                            ui.separator();

                            egui::ScrollArea::vertical()
                                .auto_shrink([false, false])
                                .max_height(370.0)
                                .show(ui, |ui| {
                                    for (index, path) in self.files.iter().enumerate() {
                                        ui.horizontal(|ui| {
                                            let is_directory = path.is_dir();
                                            ui.label(
                                                RichText::new(if is_directory { "▰" } else { "▤" })
                                                    .size(17.0)
                                                    .color(if is_directory { ACCENT } else { MUTED }),
                                            );
                                            ui.vertical(|ui| {
                                                let name = path
                                                    .file_name()
                                                    .map(|value| value.to_string_lossy().into_owned())
                                                    .unwrap_or_else(|| path.display().to_string());
                                                ui.label(
                                                    RichText::new(name)
                                                        .size(12.0)
                                                        .strong()
                                                        .color(TEXT),
                                                );
                                                ui.label(
                                                    RichText::new(path.display().to_string())
                                                        .size(9.0)
                                                        .color(MUTED),
                                                );
                                            });
                                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                                if ui
                                                    .add_enabled(!self.working, egui::Button::new(
                                                        RichText::new("×").color(MUTED),
                                                    ).frame(false))
                                                    .clicked()
                                                {
                                                    remove_index = Some(index);
                                                }
                                                let size = std::fs::metadata(path)
                                                    .ok()
                                                    .filter(|metadata| metadata.is_file())
                                                    .map(|metadata| format_bytes(metadata.len()))
                                                    .unwrap_or_else(|| "Carpeta".to_owned());
                                                ui.label(
                                                    RichText::new(size)
                                                        .size(10.0)
                                                        .color(MUTED),
                                                );
                                            });
                                        });
                                        if index + 1 < self.files.len() {
                                            ui.add_space(3.0);
                                            ui.separator();
                                        }
                                    }
                                });
                        });

                    if self.format == ArchiveFormat::SevenZip && self.files.len() > 1 {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new("7Z admite un único origen por operación en esta versión. Selecciona una carpeta o cambia a ZIP para combinar elementos.")
                                .size(11.0)
                                .color(ACCENT),
                        );
                    }
                }

                ui.add_space(16.0);

                if self.working {
                    egui::Frame::new()
                        .fill(PANEL)
                        .stroke(Stroke::new(1.0, BORDER))
                        .corner_radius(egui::CornerRadius::same(10))
                        .inner_margin(egui::Margin::same(12))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("EN PROGRESO")
                                        .size(9.0)
                                        .strong()
                                        .color(ACCENT),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(
                                        RichText::new(format!("{:.0}%", self.progress * 100.0))
                                            .size(10.0)
                                            .color(TEXT),
                                    );
                                });
                            });
                            ui.add(
                                egui::ProgressBar::new(self.progress)
                                    .desired_height(7.0)
                                    .fill(ACCENT),
                            );
                            ui.label(
                                RichText::new(&self.operation_message)
                                    .size(10.0)
                                    .color(MUTED),
                            );
                        });
                } else if let Some((success, message)) = &self.last_result {
                    egui::Frame::new()
                        .fill(PANEL)
                        .stroke(Stroke::new(1.0, BORDER))
                        .corner_radius(egui::CornerRadius::same(10))
                        .inner_margin(egui::Margin::same(12))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(if *success { "✓" } else { "!" })
                                        .size(15.0)
                                        .color(if *success { SUCCESS } else { ERROR }),
                                );
                                ui.label(
                                    RichText::new(message)
                                        .size(11.0)
                                        .color(if *success { SUCCESS } else { ERROR }),
                                );
                            });
                        });
                } else {
                    ui.label(
                        RichText::new(&self.status_message)
                            .size(10.0)
                            .color(MUTED),
                    );
                }
            });

        if request_add_files {
            self.pick_files();
        }
        if request_add_folder {
            self.pick_folder();
        }
        if request_create {
            self.start_create();
        }
        if request_extract {
            self.start_extract();
        }
        if clear_files && !self.working {
            self.files.clear();
            self.status_message = "Lista vacía".to_owned();
        }
        if let Some(index) = remove_index {
            if index < self.files.len() && !self.working {
                self.files.remove(index);
            }
        }

        if self.working {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
    }
}

fn apply_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = PANEL;
    visuals.extreme_bg_color = BG;
    visuals.faint_bg_color = PANEL_RAISED;
    visuals.override_text_color = Some(TEXT);
    visuals.selection.bg_fill = ACCENT.gamma_multiply(0.35);
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);

    visuals.widgets.noninteractive.bg_fill = PANEL;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.inactive.bg_fill = PANEL_RAISED;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(39, 43, 56);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.active.bg_fill = ACCENT.gamma_multiply(0.35);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, TEXT);

    ctx.set_visuals(visuals);
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }

    if unit == 0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1160.0, 760.0])
            .with_min_inner_size([900.0, 620.0])
            .with_title("RustRar"),
        ..Default::default()
    };

    eframe::run_native(
        "RustRar",
        options,
        Box::new(|cc| Ok(Box::new(RustRarApp::new(cc)))),
    )
}
