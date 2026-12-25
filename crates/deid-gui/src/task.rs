//! 背景作業：回報進度並可取消

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, PoisonError};

use deid_core::job::{Event, Progress};
use deid_core::logline;
use eframe::egui;

pub struct Task<T> {
    receiver: Receiver<T>,
    cancel: Arc<AtomicBool>,
    progress: Arc<Mutex<(usize, usize, String)>>,
    events: Arc<Mutex<Vec<(String, Event)>>>,
}

impl<T: Send + 'static> Task<T> {
    pub fn spawn(ctx: &egui::Context, work: impl FnOnce(&Progress) -> T + Send + 'static) -> Self {
        let (sender, receiver) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new((0, 0, String::new())));
        let events = Arc::new(Mutex::new(Vec::new()));
        let (ctx, flag, state) = (ctx.clone(), cancel.clone(), progress.clone());
        let queue = events.clone();
        std::thread::spawn(move || {
            let on_file = |done: usize, total: usize, name: &str| {
                *state.lock().unwrap_or_else(PoisonError::into_inner) =
                    (done, total, name.to_string());
                ctx.request_repaint();
            };
            let on_event = |event| {
                queue
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push((logline::now(), event));
                ctx.request_repaint();
            };
            let result = work(&Progress {
                on_file: &on_file,
                on_event: &on_event,
                cancel: &flag,
            });
            // 視窗已關閉時沒有接收端，可忽略
            let _ = sender.send(result);
            ctx.request_repaint();
        });
        Self {
            receiver,
            cancel,
            progress,
            events,
        }
    }

    pub fn poll(&self) -> Option<T> {
        self.receiver.try_recv().ok()
    }

    /// 取出尚未讀取的日誌事件與發生時間
    pub fn events(&self) -> Vec<(String, Event)> {
        std::mem::take(&mut *self.events.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn progress(&self) -> (usize, usize, String) {
        self.progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}
