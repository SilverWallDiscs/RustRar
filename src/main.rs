#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod svra;

use std::{
    collections::HashSet,
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    thread,
    time::Duration,
};

use eframe::egui::{self, Align, Color32, Layout, RichText, Stroke};
use svra::ArchiveEntry;

const BG: Color32 = Color32::from_rgb(10, 12, 15);
const SIDEBAR: Color32 = Color32::from_rgb(14, 17, 21);
const PANEL: Color32 = Color32::from_rgb(18, 22, 27);
const PANEL_HOVER: Color32 = Color32::from_rgb(25, 31, 38);
const BORDER: Color32 = Color32::from_rgb(38, 46, 55);
const TEXT: Color32 = Color32::from_rgb(230, 235, 240);
const MUTED: Color32 = Color32::from_rgb(132, 145, 158);
const ACCENT: Color32 = Color32::from_rgb(118, 174, 255);
const BAD: Color32 = Color32::from_rgb(224, 116, 116);

enum UiEvent {
    Progress { value: f32, message: String },
    Finished(Result<TaskResult, String>),
}

enum TaskResult {
    Opened { path: PathBuf, entries: Vec<ArchiveEntry> },
    Created { path: PathBuf, entries: Vec<ArchiveEntry> },
    Extracted { message: String },
}

struct SilverArchiveApp {
    archive_path: Option<PathBuf>,
    entries: Vec<ArchiveEntry>,
    current_folder: String,
    search: String,
    selected: HashSet<String>,
    focused: Option<String>,
    receiver: Option<Receiver<UiEvent>>,
    busy: bool,
    progress: f32,
    operation: String,
    status: String,
    status_error: bool,
}

impl Default for SilverArchiveApp {
    fn default() -> Self {
        Self {
            archive_path: None,
            entries: Vec::new(),
            current_folder: String::new(),
            search: String::new(),
            selected: HashSet::new(),
            focused: None,
            receiver: None,
            busy: false,
            progress: 0.0,
            operation: "Ready".to_owned(),
            status: "Abre un archivo SilverArchive o crea uno nuevo.".to_owned(),
            status_error: false,
        }
    }
}

impl SilverArchiveApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        set_theme(&cc.egui_ctx);
        Self::default()
    }

    fn spawn_task<F>(&mut self, task: F)
    where
        F: FnOnce(Sender<UiEvent>) -> Result<TaskResult, String> + Send + 'static,
    {
        let (tx, rx) = mpsc::channel();
        self.receiver = Some(rx);
        self.busy = true;
        self.progress = 0.0;
        self.operation = "Iniciando...".to_owned();
        self.status = "Procesando".to_owned();
        self.status_error = false;

        thread::spawn(move || {
            let worker_tx = tx.clone();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| task(worker_tx)))
                .unwrap_or_else(|_| Err("La operación se detuvo inesperadamente.".to_owned()));
            let _ = tx.send(UiEvent::Finished(result));
        });
    }

    fn open_archive(&mut self, path: PathBuf) {
        if self.busy {
            return;
        }

        self.spawn_task(move |tx| {
            let _ = tx.send(UiEvent::Progress {
                value: 0.05,
                message: "Leyendo el índice SVRA...".to_owned(),
            });
            let entries = svra::list_entries(&path)?;
            Ok(TaskResult::Opened { path, entries })
        });
    }

    fn create_from_files(&mut self) {
        let Some(sources) = rfd::FileDialog::new().pick_files() else {
            return;
        };
        self.create_archive(sources);
    }

    fn create_from_folder(&mut self) {
        let Some(folder) = rfd::FileDialog::new().pick_folder() else {
            return;
        };
        self.create_archive(vec![folder]);
    }

    fn create_archive(&mut self, sources: Vec<PathBuf>) {
        if self.busy || sources.is_empty() {
            return;
        }

        let Some(mut destination) = rfd::FileDialog::new()
            .set_file_name("New archive.svra")
            .add_filter("SilverArchive", &["svra"])
            .save_file()
        else {
            return;
        };

        destination.set_extension("svra");

        self.spawn_task(move |tx| {
            let progress_tx = tx.clone();
            svra::create_archive(&sources, &destination, |value, message| {
                let _ = progress_tx.send(UiEvent::Progress {
                    value,
                    message: message.to_owned(),
                });
            })?;
            let entries = svra::list_entries(&destination)?;
            Ok(TaskResult::Created {
                path: destination,
                entries,
            })
        });
    }

    fn extract_selected(&mut self) {
        if self.busy {
            return;
        }
        let Some(archive_path) = self.archive_path.clone() else {
            return;
        };

        let selected_directories = self.entries
            .iter()
            .filter(|entry| entry.is_directory && self.selected.contains(&entry.path))
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>();

        let paths = self.entries
            .iter()
            .filter(|entry| {
                self.selected.contains(&entry.path)
                    || selected_directories.iter().any(|folder| {
                        entry.path.starts_with(&format!("{folder}/"))
                    })
            })
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>();

        if paths.is_empty() {
            self.status = "Selecciona uno o más archivos o carpetas.".to_owned();
            self.status_error = true;
            return;
        }

        let Some(dialog) = rfd::FileDialog::new().pick_folder() else {
            return;
        };
        if dialog.as_os_str().is_empty() {
            return;
        }

        self.spawn_task(move |tx| {
            let progress_tx = tx.clone();
            svra::extract_selected(&archive_path, &dialog, &paths, |value, message| {
                let _ = progress_tx.send(UiEvent::Progress {
                    value,
                    message: message.to_owned(),
                });
            })?;
            Ok(TaskResult::Extracted {
                message: format!("Se extrajeron {} elementos seleccionados.", paths.len()),
            })
        });
    }

    fn extract_all(&mut self) {
        if self.busy {
            return;
        }
        let Some(archive_path) = self.archive_path.clone() else {
            return;
        };
        let Some(destination) = rfd::FileDialog::new().pick_folder() else {
            return;
        };

        self.spawn_task(move |tx| {
            let progress_tx = tx.clone();
            svra::extract_archive(&archive_path, &destination, |value, message| {
                let _ = progress_tx.send(UiEvent::Progress {
                    value,
                    message: message.to_owned(),
                });
            })?;
            Ok(TaskResult::Extracted {
                message: format!("Archivo extraído en {}.", destination.display()),
            })
        });
    }

    fn refresh(&mut self) {
        if let Some(path) = self.archive_path.clone() {
            self.open_archive(path);
        }
    }

    fn poll_events(&mut self) {
        let mut received = Vec::new();
        if let Some(receiver) = &self.receiver {
            loop {
                match receiver.try_recv() {
                    Ok(event) => received.push(event),
                    Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
                }
            }
        }

        let mut finished = false;
        for event in received {
            match event {
                UiEvent::Progress { value, message } => {
                    self.progress = value.clamp(0.0, 1.0);
                    self.operation = message;
                }
                UiEvent::Finished(result) => {
                    finished = true;
                    self.busy = false;
                    match result {
                        Ok(TaskResult::Opened { path, entries })
                        | Ok(TaskResult::Created { path, entries }) => {
                            let count = entries.len();
                            self.archive_path = Some(path);
                            self.entries = entries;
                            self.current_folder.clear();
                            self.search.clear();
                            self.selected.clear();
                            self.focused = None;
                            self.progress = 1.0;
                            self.status = format!("Archivo cargado. {count} elementos indexados.");
                            self.status_error = false;
                            self.operation = "Archivo listo".to_owned();
                        }
                        Ok(TaskResult::Extracted { message }) => {
                            self.progress = 1.0;
                            self.status = message;
                            self.status_error = false;
                            self.operation = "Extracción completa".to_owned();
                        }
                        Err(error) => {
                            self.status = error;
                            self.status_error = true;
                            self.operation = "Error en la operación".to_owned();
                        }
                    }
                }
            }
        }

        if finished {
            self.receiver = None;
        }
    }

    fn visible_entries(&self) -> Vec<ArchiveEntry> {
        let query = self.search.trim().to_lowercase();
        let mut entries = self.entries
            .iter()
            .filter(|entry| {
                if !query.is_empty() {
                    return entry.path.to_lowercase().contains(&query);
                }
                immediate_child(&entry.path, &self.current_folder)
            })
            .cloned()
            .collect::<Vec<_>>();

        entries.sort_by(|left, right| {
            right.is_directory.cmp(&left.is_directory)
                .then_with(|| entry_name(&left.path).to_lowercase().cmp(&entry_name(&right.path).to_lowercase()))
        });
        entries
    }

    fn selected_entry(&self) -> Option<&ArchiveEntry> {
        let path = self.focused.as_ref()?;
        self.entries.iter().find(|entry| &entry.path == path)
    }

    fn navigate_to(&mut self, folder: String) {
        self.current_folder = folder;
        self.selected.clear();
        self.focused = None;
        self.search.clear();
    }

    fn total_original_size(&self) -> u64 {
        self.entries.iter().filter(|entry| !entry.is_directory).map(|entry| entry.size).sum()
    }

    fn selected_count(&self) -> usize {
        self.selected.len()
    }
}

impl eframe::App for SilverArchiveApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_events();

        let dropped = ctx.input(|input| input.raw.dropped_files.clone());
        if !self.busy {
            for file in dropped {
                if let Some(path) = file.path {
                    if path.extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("svra"))
                    {
                        self.open_archive(path);
                        break;
                    }
                }
            }
        }

        let mut open_clicked = false;
        let mut create_files_clicked = false;
        let mut create_folder_clicked = false;
        let mut extract_selected_clicked = false;
        let mut extract_all_clicked = false;
        let mut refresh_clicked = false;
        let mut navigate_root = false;
        let mut navigate_folder = None;

        egui::TopBottomPanel::top("top_header")
            .frame(egui::Frame::new().fill(SIDEBAR).inner_margin(egui::Margin::same(16)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("SilverArchive").size(21.0).strong().color(TEXT));
                        ui.label(RichText::new("EXPLORADOR DE ARCHIVOS SVRA").size(9.0).strong().color(MUTED));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let state = if self.busy { "PROCESANDO" } else if self.archive_path.is_some() { "ARCHIVO ABIERTO" } else { "SIN ARCHIVO" };
                        ui.label(RichText::new(state).size(9.0).strong().color(if self.busy { ACCENT } else { MUTED }));
                        ui.add_space(10.0);
                        ui.label(RichText::new("SVRA  /  FORMATO 1").size(9.0).color(MUTED));
                    });
                });
            });

        egui::TopBottomPanel::top("toolbar")
            .frame(egui::Frame::new().fill(PANEL).inner_margin(egui::Margin::symmetric(14, 10)))
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(!self.busy, egui::Button::new("Abrir archivo")).clicked() {
                        open_clicked = true;
                    }
                    if ui.add_enabled(!self.busy, egui::Button::new("Crear desde archivos")).clicked() {
                        create_files_clicked = true;
                    }
                    if ui.add_enabled(!self.busy, egui::Button::new("Crear desde carpeta")).clicked() {
                        create_folder_clicked = true;
                    }
                    ui.separator();
                    if ui.add_enabled(!self.busy && !self.selected.is_empty(), egui::Button::new("Extraer selección")).clicked() {
                        extract_selected_clicked = true;
                    }
                    if ui.add_enabled(!self.busy && self.archive_path.is_some(), egui::Button::new("Extraer todo")).clicked() {
                        extract_all_clicked = true;
                    }
                    if ui.add_enabled(!self.busy && self.archive_path.is_some(), egui::Button::new("Actualizar")).clicked() {
                        refresh_clicked = true;
                    }
                });
            });

        egui::SidePanel::left("folder_sidebar")
            .default_width(238.0)
            .width_range(190.0..=310.0)
            .resizable(true)
            .frame(egui::Frame::new().fill(SIDEBAR).inner_margin(egui::Margin::same(12)))
            .show(ctx, |ui| {
                ui.label(RichText::new("ESTRUCTURA DEL ARCHIVO").size(9.0).strong().color(MUTED));
                ui.add_space(10.0);

                let root_label = self.archive_path.as_ref()
                    .and_then(|path| path.file_name())
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| "Raíz del archivo".to_owned());

                if ui.selectable_label(self.current_folder.is_empty(), RichText::new(root_label).strong()).clicked() {
                    navigate_root = true;
                }

                ui.add_space(6.0);
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    let mut folders = self.entries.iter()
                        .filter(|entry| entry.is_directory)
                        .map(|entry| entry.path.clone())
                        .collect::<Vec<_>>();
                    folders.sort_by_key(|path| (path.matches('/').count(), path.to_lowercase()));
                    folders.dedup();

                    for folder in folders {
                        let depth = folder.matches('/').count();
                        let selected = self.current_folder == folder;
                        ui.horizontal(|ui| {
                            ui.add_space((depth * 13) as f32);
                            let label = format!("CARPETA  {}", entry_name(&folder));
                            if ui.selectable_label(selected, label).clicked() {
                                navigate_folder = Some(folder.clone());
                            }
                        });
                    }
                });
            });

        egui::SidePanel::right("inspector")
            .default_width(254.0)
            .width_range(210.0..=330.0)
            .resizable(true)
            .frame(egui::Frame::new().fill(SIDEBAR).inner_margin(egui::Margin::same(14)))
            .show(ctx, |ui| {
                ui.label(RichText::new("PROPIEDADES").size(9.0).strong().color(MUTED));
                ui.add_space(14.0);

                if let Some(entry) = self.selected_entry() {
                    ui.label(RichText::new(entry_name(&entry.path)).size(15.0).strong().color(TEXT));
                    ui.label(RichText::new(if entry.is_directory { "CARPETA" } else { "ARCHIVO" }).size(9.0).strong().color(ACCENT));
                    ui.add_space(12.0);
                    ui.separator();
                    detail_row(ui, "Tamaño original", &format_bytes(if entry.is_directory { folder_size(&self.entries, &entry.path) } else { entry.size }));
                    if !entry.is_directory {
                        detail_row(ui, "Datos almacenados", &format_bytes(entry.packed_size));
                        let ratio = if entry.size > 0 {
                            (1.0 - entry.packed_size as f64 / entry.size as f64) * 100.0
                        } else { 0.0 };
                        detail_row(ui, "Ahorro", &format!("{ratio:.1}%"));
                    } else {
                        detail_row(ui, "Elementos", &folder_item_count(&self.entries, &entry.path).to_string());
                    }
                    ui.add_space(12.0);
                    ui.label(RichText::new("RUTA DENTRO DEL ARCHIVO").size(9.0).strong().color(MUTED));
                    ui.add_space(4.0);
                    ui.label(RichText::new(&entry.path).size(10.0).color(TEXT));
                } else if let Some(path) = &self.archive_path {
                    ui.label(RichText::new("Información del archivo").size(14.0).strong().color(TEXT));
                    ui.add_space(12.0);
                    detail_row(ui, "Elementos", &self.entries.len().to_string());
                    detail_row(ui, "Archivos", &self.entries.iter().filter(|entry| !entry.is_directory).count().to_string());
                    detail_row(ui, "Carpetas", &self.entries.iter().filter(|entry| entry.is_directory).count().to_string());
                    detail_row(ui, "Tamaño original", &format_bytes(self.total_original_size()));
                    if let Ok(metadata) = std::fs::metadata(path) {
                        detail_row(ui, "Tamaño del archivo", &format_bytes(metadata.len()));
                    }
                    ui.add_space(12.0);
                    ui.label(RichText::new("UBICACIÓN DEL ARCHIVO").size(9.0).strong().color(MUTED));
                    ui.label(RichText::new(path.display().to_string()).size(10.0).color(TEXT));
                } else {
                    ui.label(RichText::new("Nada seleccionado").color(MUTED));
                    ui.add_space(8.0);
                    ui.label(RichText::new("Abre un archivo .svra para inspeccionar sus archivos, carpetas y tamaños.").size(11.0).color(MUTED));
                }
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin::same(18)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        let title = if self.current_folder.is_empty() {
                            "Contenido del archivo".to_owned()
                        } else {
                            entry_name(&self.current_folder).to_owned()
                        };
                        ui.heading(RichText::new(title).size(20.0).color(TEXT));
                        ui.label(RichText::new(format!("{} elementos  /  {} originales", self.entries.len(), format_bytes(self.total_original_size()))).size(10.0).color(MUTED));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_sized([200.0, 28.0], egui::TextEdit::singleline(&mut self.search).hint_text("Buscar en el archivo"));
                    });
                });

                ui.add_space(12.0);
                egui::Frame::new()
                    .fill(PANEL)
                    .stroke(Stroke::new(1.0, BORDER))
                    .corner_radius(egui::CornerRadius::same(7))
                    .inner_margin(egui::Margin::symmetric(10, 8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if ui.selectable_label(self.current_folder.is_empty(), "Archivo").clicked() {
                                navigate_root = true;
                            }
                            let parts = self.current_folder.split('/').filter(|part| !part.is_empty()).collect::<Vec<_>>();
                            let mut path = String::new();
                            for part in parts {
                                path.push_str(if path.is_empty() { "" } else { "/" });
                                path.push_str(part);
                                ui.label(RichText::new("/").color(MUTED));
                                if ui.selectable_label(false, part).clicked() {
                                    navigate_folder = Some(path.clone());
                                }
                            }
                            if !self.search.is_empty() {
                                ui.label(RichText::new("RESULTADOS DE BÚSQUEDA").size(9.0).strong().color(ACCENT));
                            }
                        });
                    });

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("NOMBRE").size(9.0).strong().color(MUTED));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new("COMPRIMIDO").size(9.0).strong().color(MUTED));
                        ui.add_space(54.0);
                        ui.label(RichText::new("ORIGINAL").size(9.0).strong().color(MUTED));
                        ui.add_space(58.0);
                        ui.label(RichText::new("TIPO").size(9.0).strong().color(MUTED));
                    });
                });
                ui.separator();

                if self.archive_path.is_none() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(90.0);
                        ui.label(RichText::new("SilverArchive").size(25.0).strong().color(TEXT));
                        ui.add_space(8.0);
                        ui.label(RichText::new("Abre un archivo .svra para explorar su contenido.").size(13.0).color(MUTED));
                        ui.add_space(18.0);
                        if ui.button("Abrir SilverArchive").clicked() {
                            open_clicked = true;
                        }
                    });
                } else {
                    let visible = self.visible_entries();
                    let mut clicked_path: Option<String> = None;
                    let mut double_clicked_folder: Option<String> = None;
                    let ctrl = ui.input(|input| input.modifiers.ctrl);

                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if visible.is_empty() {
                                ui.add_space(24.0);
                                ui.label(RichText::new(if self.search.is_empty() { "Esta carpeta está vacía." } else { "No se encontraron elementos." }).color(MUTED));
                            }

                            for entry in &visible {
                                ui.horizontal(|ui| {
                                    let is_selected = self.selected.contains(&entry.path);
                                    let name = entry_name(&entry.path);
                                    let prefix = if entry.is_directory { "CARPETA   " } else { "ARCHIVO  " };
                                    let response = ui.selectable_label(is_selected, format!("{prefix}{name}"));
                                    if response.clicked() {
                                        clicked_path = Some(entry.path.clone());
                                    }
                                    if response.double_clicked() && entry.is_directory {
                                        double_clicked_folder = Some(entry.path.clone());
                                    }

                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.label(RichText::new(format_bytes(if entry.is_directory { folder_packed_size(&self.entries, &entry.path) } else { entry.packed_size })).size(10.0).color(MUTED));
                                        ui.add_space(54.0);
                                        let size = if entry.is_directory { folder_size(&self.entries, &entry.path) } else { entry.size };
                                        ui.label(RichText::new(format_bytes(size)).size(10.0).color(MUTED));
                                        ui.add_space(58.0);
                                        ui.label(RichText::new(if entry.is_directory { "CARPETA" } else { "ARCHIVO" }).size(9.0).color(MUTED));
                                    });
                                });
                                ui.separator();
                            }
                        });

                    if let Some(path) = clicked_path {
                        if ctrl {
                            if !self.selected.insert(path.clone()) {
                                self.selected.remove(&path);
                            }
                        } else {
                            self.selected.clear();
                            self.selected.insert(path.clone());
                        }
                        self.focused = self.selected.contains(&path).then_some(path);
                    }
                    if let Some(folder) = double_clicked_folder {
                        navigate_folder = Some(folder);
                    }
                }

                if self.busy {
                    ui.add_space(8.0);
                    ui.label(RichText::new(&self.operation).size(10.0).color(MUTED));
                    ui.add(egui::ProgressBar::new(self.progress).desired_height(6.0).fill(ACCENT));
                }
            });

        egui::TopBottomPanel::bottom("status_bar")
            .frame(egui::Frame::new().fill(SIDEBAR).inner_margin(egui::Margin::symmetric(12, 7)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{} ELEMENTOS", self.entries.len())).size(9.0).strong().color(MUTED));
                    ui.separator();
                    ui.label(RichText::new(format!("{} SELECCIONADOS", self.selected_count())).size(9.0).strong().color(MUTED));
                    ui.separator();
                    ui.label(RichText::new(&self.status).size(10.0).color(if self.status_error { BAD } else { MUTED }));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new("SILVERARCHIVE").size(9.0).strong().color(MUTED));
                    });
                });
            });

        if open_clicked {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("SilverArchive", &["svra"])
                .pick_file()
            {
                self.open_archive(path);
            }
        }
        if create_files_clicked {
            self.create_from_files();
        }
        if create_folder_clicked {
            self.create_from_folder();
        }
        if extract_selected_clicked {
            self.extract_selected();
        }
        if extract_all_clicked {
            self.extract_all();
        }
        if refresh_clicked {
            self.refresh();
        }
        if navigate_root {
            self.navigate_to(String::new());
        }
        if let Some(folder) = navigate_folder {
            self.navigate_to(folder);
        }

        if self.busy {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
    }
}

fn set_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = PANEL;
    visuals.extreme_bg_color = BG;
    visuals.faint_bg_color = PANEL_HOVER;
    visuals.override_text_color = Some(TEXT);
    visuals.selection.bg_fill = Color32::from_rgb(42, 73, 108);
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);

    visuals.widgets.noninteractive.bg_fill = PANEL;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.inactive.bg_fill = PANEL;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.hovered.bg_fill = PANEL_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.active.bg_fill = Color32::from_rgb(35, 56, 82);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, TEXT);
    ctx.set_visuals(visuals);
}

fn detail_row(ui: &mut egui::Ui, key: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(key).size(10.0).color(MUTED));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(value).size(10.0).strong().color(TEXT));
        });
    });
}

fn entry_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn immediate_child(path: &str, parent: &str) -> bool {
    let remainder = if parent.is_empty() {
        path
    } else {
        let Some(remainder) = path.strip_prefix(&format!("{parent}/")) else {
            return false;
        };
        remainder
    };
    !remainder.is_empty() && !remainder.contains('/')
}

fn folder_size(entries: &[ArchiveEntry], folder: &str) -> u64 {
    entries.iter()
        .filter(|entry| !entry.is_directory && entry.path.starts_with(&format!("{folder}/")))
        .map(|entry| entry.size)
        .sum()
}

fn folder_packed_size(entries: &[ArchiveEntry], folder: &str) -> u64 {
    entries.iter()
        .filter(|entry| !entry.is_directory && entry.path.starts_with(&format!("{folder}/")))
        .map(|entry| entry.packed_size)
        .sum()
}

fn folder_item_count(entries: &[ArchiveEntry], folder: &str) -> usize {
    entries.iter()
        .filter(|entry| entry.path.starts_with(&format!("{folder}/")))
        .count()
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
            .with_inner_size([1320.0, 820.0])
            .with_min_inner_size([1000.0, 650.0])
            .with_title("SilverArchive"),
        ..Default::default()
    };

    eframe::run_native(
        "SilverArchive",
        options,
        Box::new(|cc| Ok(Box::new(SilverArchiveApp::new(cc)))),
    )
}
