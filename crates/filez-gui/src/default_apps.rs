//! Background loading and updates for Default Apps settings.

use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

use filez_core::default_apps::{self, FormatApps};
use filez_core::desktop_apps::{self, DesktopApp};

#[derive(Default)]
pub(crate) struct DefaultAppsState {
    pub rows: Vec<FormatApps>,
    pub search: String,
    pub message: Option<String>,
    pending: Option<Receiver<Result<Vec<FormatApps>, String>>>,
}

impl DefaultAppsState {
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub fn request(&mut self, change: Option<(String, DesktopApp)>) {
        if self.busy() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        match thread::Builder::new().name("filez-default-apps".into()).spawn(move || {
            let result = (|| {
                if let Some((mime, app)) = change {
                    desktop_apps::set_default(&mime, &app).map_err(|e| e.to_string())?;
                }
                Ok(default_apps::load())
            })();
            let _ = tx.send(result);
        }) {
            Ok(_) => {
                self.pending = Some(rx);
                self.message = None;
            }
            Err(err) => self.message = Some(format!("Could not start desktop lookup: {err}")),
        }
    }

    pub fn poll(&mut self) {
        let result = match self.pending.as_ref().map(Receiver::try_recv) {
            Some(Ok(result)) => result,
            Some(Err(TryRecvError::Disconnected)) => Err("Desktop lookup stopped unexpectedly".into()),
            Some(Err(TryRecvError::Empty)) | None => return,
        };
        self.pending = None;
        match result {
            Ok(rows) => self.rows = rows,
            Err(err) => self.message = Some(err),
        }
    }
}
