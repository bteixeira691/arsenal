use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use crate::history;
use crate::install;
use crate::transfer;

use super::*;

const STATUS_TTL: Duration = Duration::from_secs(8);

pub(super) enum InstallMessage {
    Progress(install::Progress),
    Done(Result<install::Installed, String>),
    Cancelled,
}

enum InstallFinish {
    Done(Result<install::Installed, String>),
    Cancelled,
}

pub struct InstallJob {
    pub(super) receiver: Receiver<InstallMessage>,
    pub progress: install::Progress,
    pub started: Instant,
    pub spinner: usize,
    pub target: String,
    pub cancel: Arc<AtomicBool>,
}

impl InstallJob {
    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }
}

pub(super) enum BackgroundResult {
    Save {
        path: PathBuf,
        note: Option<String>,
        result: Result<(), String>,
    },
    Export {
        name: String,
        result: Result<PathBuf, String>,
    },
    Import(Result<transfer::ImportReport, String>),
    Restore {
        label: String,
        result: Result<history::Snapshot, String>,
    },
}

pub struct BackgroundJob {
    pub(super) receiver: Receiver<BackgroundResult>,
    pub label: String,
    pub started: Instant,
}

impl BackgroundJob {
    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }
}

impl App {
    pub fn start_install(&mut self, request: install::Request) {
        let target = request.url.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (sender, receiver) = mpsc::channel();
        let progress_sender = sender.clone();
        thread::spawn(move || {
            let mut report = move |progress| {
                let _ = progress_sender.send(InstallMessage::Progress(progress));
            };
            let message = match install::install_with_progress_and_cancel(
                &request,
                &mut report,
                &worker_cancel,
            ) {
                Ok(installed) => InstallMessage::Done(Ok(installed)),
                Err(_) if worker_cancel.load(Ordering::Relaxed) => InstallMessage::Cancelled,
                Err(error) => InstallMessage::Done(Err(format!("{error:#}"))),
            };
            let _ = sender.send(message);
        });
        self.install_job = Some(InstallJob {
            receiver,
            progress: install::Progress::start(format!("cloning {target}")),
            started: Instant::now(),
            spinner: 0,
            target,
            cancel,
        });
        self.mode = Mode::InstallProgress;
    }

    pub(super) fn on_install_progress(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Esc
            || (key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c'))
        {
            self.cancel_install();
        }
    }

    pub(super) fn cancel_install(&mut self) {
        if let Some(job) = &self.install_job {
            job.cancel.store(true, Ordering::Relaxed);
            self.set_status("Cancelling install…", Level::Warning);
        }
    }

    fn poll_install(&mut self) {
        let mut finished = None;
        if let Some(job) = self.install_job.as_mut() {
            while let Ok(message) = job.receiver.try_recv() {
                match message {
                    InstallMessage::Progress(progress) => job.progress = progress,
                    InstallMessage::Done(result) => finished = Some(InstallFinish::Done(result)),
                    InstallMessage::Cancelled => finished = Some(InstallFinish::Cancelled),
                }
            }
            job.spinner = job.spinner.wrapping_add(1);
        }
        match finished {
            Some(InstallFinish::Done(result)) => {
                self.install_job = None;
                self.after_install(result);
            }
            Some(InstallFinish::Cancelled) => {
                self.install_job = None;
                self.after_install_cancelled();
            }
            None => {}
        }
    }

    fn poll_background(&mut self) {
        let result = self
            .background
            .as_ref()
            .and_then(|job| job.receiver.try_recv().ok());
        if let Some(result) = result {
            self.handle_background(result);
        }
    }

    fn handle_background(&mut self, result: BackgroundResult) {
        self.background = None;
        match result {
            BackgroundResult::Save { path, note, result } => {
                self.saving = false;
                match result {
                    Ok(()) => {
                        if let Some(editor) = self.editor.as_mut()
                            && editor.path == path
                        {
                            editor.dirty = false;
                            if let Ok(bytes) = fs::read(&path) {
                                editor.fingerprint = asset::fingerprint_bytes(&bytes);
                            }
                        }
                        self.reload(true);
                        let suffix = note.map(|note| format!(" ({note})")).unwrap_or_default();
                        self.set_status(
                            format!("Saved {}{suffix}", path.display()),
                            Level::Success,
                        );
                    }
                    Err(error) => self.set_status(format!("Save failed: {error}"), Level::Error),
                }
            }
            BackgroundResult::Export { name, result } => match result {
                Ok(path) => self.set_status(
                    format!("Exported {name} -> {}", path.display()),
                    Level::Success,
                ),
                Err(error) => self.set_status(format!("Export failed: {error}"), Level::Error),
            },
            BackgroundResult::Import(result) => match result {
                Ok(report) => {
                    self.reload(false);
                    let imported = report
                        .imported
                        .iter()
                        .filter(|item| {
                            matches!(item.action.as_str(), "imported" | "renamed" | "overwritten")
                        })
                        .count();
                    let level = if report.failed > 0 {
                        Level::Error
                    } else if imported == 0 {
                        Level::Warning
                    } else {
                        Level::Success
                    };
                    self.set_status(
                        format!(
                            "Import: {imported} imported, {} skipped, {} failed",
                            report.skipped, report.failed
                        ),
                        level,
                    );
                }
                Err(error) => self.set_status(format!("Import failed: {error}"), Level::Error),
            },
            BackgroundResult::Restore { label, result } => match result {
                Ok(snapshot) => {
                    self.reload(true);
                    self.set_status(
                        format!(
                            "Restored {label} to v{} ({} file(s))",
                            snapshot.version,
                            snapshot.files.len()
                        ),
                        Level::Success,
                    );
                }
                Err(error) => self.set_status(format!("Restore failed: {error}"), Level::Error),
            },
        }
    }

    pub(super) fn busy(&self) -> bool {
        self.background.is_some() || self.install_job.is_some()
    }

    pub fn after_install(&mut self, outcome: Result<install::Installed, String>) {
        match outcome {
            Ok(done) => {
                self.last_install = None;
                self.mode = Mode::Normal;
                self.reload(false);
                self.reveal_path(&done.path);
                self.set_status(
                    format!(
                        "Installed {} `{}` ({} file(s)) → {}",
                        done.kind.as_str(),
                        done.name,
                        done.files,
                        done.path.display()
                    ),
                    Level::Success,
                );
            }
            Err(error) => {
                self.set_status(format!("Install failed: {error}"), Level::Error);
                if let Some(mut form) = self.last_install.take() {
                    form.error = Some(error);
                    form.focus = InstallField::Url;
                    self.install = Some(form);
                    self.mode = Mode::Install;
                }
            }
        }
    }

    fn after_install_cancelled(&mut self) {
        self.last_install = None;
        self.install = None;
        self.mode = Mode::Normal;
        self.set_status("Install cancelled", Level::Warning);
    }
    pub fn tick(&mut self) {
        self.poll_install();
        self.poll_background();
        if let Some(status) = &self.status
            && status.at.elapsed() > STATUS_TTL
        {
            self.status = None;
        }
    }
}
