use std::fs;
use std::sync::mpsc;
use std::thread;
use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui_textarea::TextArea;

use crate::asset;
use crate::history;

use super::*;

#[derive(Clone, Debug)]
pub struct DocumentEditor {
    pub path: PathBuf,
    pub label: String,
    pub textarea: TextArea<'static>,
    pub dirty: bool,
    pub fingerprint: asset::Fingerprint,
}

impl App {
    pub(super) fn on_edit(&mut self, key: KeyEvent) {
        if self.saving {
            return;
        }
        if self.discard_prompt {
            match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') => self.close_editor(),
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    self.discard_prompt = false;
                }
                _ => {}
            }
            return;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('s') {
            self.save_editor();
            return;
        }
        if key.code == KeyCode::Esc {
            if self.editor.as_ref().is_some_and(|editor| editor.dirty) {
                self.discard_prompt = true;
            } else {
                self.close_editor();
            }
            return;
        }
        let Some(editor) = self.editor.as_mut() else {
            self.mode = Mode::Normal;
            return;
        };
        let modified = if ctrl && key.code == KeyCode::Char('z') {
            editor.textarea.undo()
        } else if ctrl && key.code == KeyCode::Char('r') {
            editor.textarea.redo()
        } else {
            editor.textarea.input(key)
        };
        if modified {
            editor.dirty = true;
        }
    }

    pub(super) fn open_editor(&mut self) {
        let Some(asset) = self.current() else {
            return;
        };
        let path = asset.path.clone();
        let label = asset.name.clone();
        match fs::read_to_string(&path) {
            Ok(text) => {
                let fingerprint = asset::fingerprint_bytes(text.as_bytes());
                let lines: Vec<String> = text.split('\n').map(str::to_string).collect();
                let mut textarea = TextArea::new(lines);
                textarea.set_tab_length(4);
                textarea.set_hard_tab_indent(false);
                self.editor = Some(DocumentEditor {
                    path,
                    label,
                    textarea,
                    dirty: false,
                    fingerprint,
                });
                self.discard_prompt = false;
                self.mode = Mode::Edit;
            }
            Err(error) => self.set_status(
                format!("Cannot edit {}: {error}", path.display()),
                Level::Error,
            ),
        }
    }

    fn save_editor(&mut self) {
        if self.saving || self.busy() {
            self.set_status("Another operation is still running", Level::Warning);
            return;
        }
        let bundle = self
            .current()
            .map(|asset| asset.is_bundle())
            .unwrap_or(false);
        let Some(editor) = self.editor.as_ref() else {
            return;
        };
        let path = editor.path.clone();
        let expected = editor.fingerprint;
        let text = editor.textarea.lines().join("\n");
        let history_root = self.data_dir.join("history");
        let history_cfg = self.cfg.history.clone();
        let (sender, receiver) = mpsc::channel();
        let worker_path = path.clone();
        thread::spawn(move || {
            let current = fs::read(&worker_path).ok();
            if current
                .as_deref()
                .map(asset::fingerprint_bytes)
                .is_none_or(|fingerprint| fingerprint != expected)
            {
                let _ = sender.send(BackgroundResult::Save {
                    path: worker_path,
                    note: None,
                    result: Err("file changed on disk; reopen the editor".into()),
                });
                return;
            }
            let note = history::snapshot_before_write(
                &history_root,
                &worker_path,
                bundle,
                "edit",
                &history_cfg,
            );
            let result =
                asset::write_atomic(&worker_path, &text).map_err(|error| error.to_string());
            let _ = sender.send(BackgroundResult::Save {
                path: worker_path,
                note,
                result,
            });
        });
        self.saving = true;
        self.background = Some(BackgroundJob {
            receiver,
            label: "saving".into(),
            started: Instant::now(),
        });
        self.set_status(format!("Saving {}", path.display()), Level::Info);
    }

    fn close_editor(&mut self) {
        self.editor = None;
        self.discard_prompt = false;
        self.mode = Mode::Normal;
    }
}
