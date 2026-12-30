//! Cutting a recording and hiding parts of it. The original is never changed: saving makes a new recording.

use crate::{
    app::{EditWindow, Hidden, image, list, window_of, work_area},
    win::{
        Handle,
        ffmpeg::{self, Ended, Facts},
        log,
        player::{self, Player, Shown},
        recorder::{Take, names},
    },
};
use slint::{ComponentHandle, Image, Model, VecModel, Weak};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use taketwo_core::formats::Hide;
use windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow;

const STAGE: (f64, f64) = (760.0, 405.0);
const STRIP: usize = 12;
const HELP: &str = "Drag the blue ends to choose what to keep. Your original is never changed.";
const HIDING: &str = "Drag the box over what to hide, and its corner to size it. It's hidden for as long as the blue bar under the video lasts.";

pub struct Editor {
    ui: EditWindow,
    take: Take,
    player: Player,
    hidden: Rc<VecModel<Hidden>>,
    saving: RefCell<Option<Arc<AtomicBool>>>,
    done: fn(Option<Take>),
}

fn clock(s: f64) -> String {
    let tenths = (s.max(0.0) * 10.0).round() as u64;
    let (h, m, s, t) = (tenths / 36_000, tenths / 600 % 60, tenths / 10 % 60, tenths % 10);
    if h > 0 { format!("{h}:{m:02}:{s:02}.{t}") } else { format!("{m}:{s:02}.{t}") }
}

impl Editor {
    pub fn open(take: &Take, near: Handle, done: fn(Option<Take>)) -> Result<Rc<Self>, slint::PlatformError> {
        let ui = EditWindow::new()?;
        let (w, h) = (take.size.0.max(1) as f64, take.size.1.max(1) as f64);
        let k = (STAGE.0 / w).min(STAGE.1 / h);
        ui.set_picture_width((w * k) as f32);
        ui.set_picture_height((h * k) as f32);
        // Twice as sharp as needed at 100%, so it also looks right on scaled screens, but never bigger than the video.
        let k = (k * 2.0).min(1.0);
        let size = (((w * k) as usize).max(2), ((h * k) as usize).max(2));
        let weak = ui.as_weak();
        let long = take.seconds;
        let show = move |s: Shown| {
            let _ = weak.upgrade_in_event_loop(move |u| match s {
                Shown::Picture(px, at) => {
                    u.set_picture(image(size.0 as u32, size.1 as u32, &px));
                    if let Some(at) = at.filter(|_| u.get_playing()) {
                        u.set_now((at / long) as f32);
                        say(&u, long);
                    }
                }
                Shown::Stopped => u.set_playing(false),
            });
        };
        let me = Rc::new(Self {
            player: Player::new(take.master.clone(), take.tracks > 0, size, show),
            ui,
            take: take.clone(),
            hidden: Rc::default(),
            saving: RefCell::default(),
            done,
        });
        me.connect();
        let u = &me.ui;
        u.set_least((0.1 / long).min(1.0) as f32);
        u.set_hidden(me.hidden.clone().into());
        u.set_message(HELP.into());
        say(u, long);
        u.set_strip(list(vec![Image::default(); STRIP]));
        me.player.seek(0.0);
        me.load_strip();
        u.show()?;
        let room = work_area(near).height() as f32 / u.window().scale_factor();
        u.set_limit((room - 40.0).max(400.0));
        Ok(me)
    }

    fn load_strip(&self) {
        let (weak, file, long): (Weak<EditWindow>, _, _) = (self.ui.as_weak(), self.take.master.clone(), self.take.seconds);
        let h = (160 * self.take.size.1 / self.take.size.0.max(1)).clamp(2, 400);
        std::thread::spawn(move || {
            for i in 0..STRIP {
                let Some(px) = player::picture(&file, long * (i as f64 + 0.5) / STRIP as f64, (160, h), false) else { continue };
                let sent = weak.upgrade_in_event_loop(move |u| u.get_strip().set_row_data(i, image(160, h as u32, &px)));
                if sent.is_err() {
                    return;
                }
            }
        });
    }

    fn connect(self: &Rc<Self>) {
        macro_rules! on {
            ($event:ident, |$a:ident $(, $x:ident)*| $body:expr) => {{
                let weak = Rc::downgrade(self);
                self.ui.$event(move |$($x),*| if let Some($a) = weak.upgrade() { $body; });
            }};
        }
        on!(on_look, |a| a.look());
        on!(on_play, |a| a.play());
        on!(on_start_here, |a| {
            a.pause();
            a.ui.set_from(a.ui.get_now().clamp(0.0, a.ui.get_to() - a.ui.get_least()));
            say(&a.ui, a.take.seconds)
        });
        on!(on_end_here, |a| {
            a.pause();
            a.ui.set_to(a.ui.get_now().clamp(a.ui.get_from() + a.ui.get_least(), 1.0));
            say(&a.ui, a.take.seconds)
        });
        on!(on_step, |a, way, far| {
            let by = f64::from(way) * if far { 1.0 } else { 1.0 / a.take.fps };
            a.ui.set_now((f64::from(a.ui.get_now()) + by / a.take.seconds).clamp(0.0, 1.0) as f32);
            a.look()
        });
        on!(on_add, |a| {
            a.pause();
            // The whole video at first: showing something by accident is worse than hiding it for too long.
            a.hidden.push(Hidden { x: 0.35, y: 0.4, width: 0.3, height: 0.2, from: 0.0, to: 1.0, black: false });
            a.ui.set_chosen(a.hidden.row_count() as i32 - 1);
            a.ui.set_message(HIDING.into())
        });
        on!(on_remove, |a| {
            let i = a.ui.get_chosen();
            a.ui.set_chosen(-1);
            if i >= 0 && (i as usize) < a.hidden.row_count() {
                a.hidden.remove(i as usize);
            }
        });
        on!(on_change, |a, i, h| if (i as usize) < a.hidden.row_count() {
            a.hidden.set_row_data(i as usize, h)
        });
        on!(on_save, |a| a.save());
        on!(on_cancel, |a| a.cancel());
        let weak = Rc::downgrade(self);
        self.ui.window().on_close_requested(move || {
            if let Some(a) = weak.upgrade() {
                a.cancel();
            }
            slint::CloseRequestResponse::KeepWindowShown
        });
    }

    pub fn come_forward(&self) {
        if let Some(h) = window_of(self.ui.window()) {
            let _ = unsafe { SetForegroundWindow(h.window()) };
        }
    }

    pub fn close(&self) {
        if let Some(s) = &*self.saving.borrow() {
            s.store(true, Ordering::Relaxed);
        }
        self.player.stop();
        let _ = self.ui.hide();
    }

    fn cancel(&self) {
        if let Some(s) = &*self.saving.borrow() {
            return s.store(true, Ordering::Relaxed);
        }
        self.close();
        (self.done)(None);
    }

    fn pause(&self) {
        self.player.stop();
        self.ui.set_playing(false);
    }

    fn look(&self) {
        self.pause();
        say(&self.ui, self.take.seconds);
        let t = f64::from(self.ui.get_now()) * self.take.seconds;
        self.player.seek(t.min(self.take.seconds - 1.0 / self.take.fps));
    }

    /// Plays only what will be kept, starting over when the playhead is outside it or at the end.
    fn play(&self) {
        if self.player.playing() {
            return self.pause();
        }
        let long = self.take.seconds;
        let (from, to, now) = (f64::from(self.ui.get_from()) * long, f64::from(self.ui.get_to()) * long, f64::from(self.ui.get_now()) * long);
        let start = if now < from || now > to - 0.1 { from } else { now };
        self.ui.set_now((start / long) as f32);
        self.ui.set_playing(true);
        self.player.play(start, to);
    }

    fn save(self: &Rc<Self>) {
        if self.saving.borrow().is_some() {
            return;
        }
        self.pause();
        let cancel = Arc::new(AtomicBool::new(false));
        *self.saving.borrow_mut() = Some(cancel.clone());
        let u = &self.ui;
        u.set_saving(true);
        u.set_progress(0.0);
        u.set_message("Making the edited copy…".into());
        let t = self.take.clone();
        let (from, to) = (f64::from(u.get_from()) * t.seconds, f64::from(u.get_to()) * t.seconds);
        let hides: Vec<Hide> = self
            .hidden
            .iter()
            .map(|h| Hide {
                x: h.x.into(),
                y: h.y.into(),
                width: h.width.into(),
                height: h.height.into(),
                from: f64::from(h.from) * t.seconds,
                to: f64::from(h.to) * t.seconds,
                black: h.black,
            })
            .collect();
        let weak = u.as_weak();
        let done = self.done;
        std::thread::spawn(move || {
            let master = ffmpeg::session().join(format!("{}-edit.nut", names("").0));
            let facts = Facts { seconds: t.seconds, size: t.size, fps: t.fps, tracks: t.tracks };
            let bar = weak.clone();
            let progress = move |p: f64| _ = bar.upgrade_in_event_loop(move |u| u.set_progress(p as f32));
            let made = ffmpeg::edit(&t.master, &master, (from, to - from), &hides, facts, &progress, &cancel);
            let trouble = match made {
                Ok(()) => {
                    let _ = weak.upgrade_in_event_loop(|u| _ = u.hide());
                    return done(Some(Take { master, size: (t.size.0 & !1, t.size.1 & !1), seconds: to - from, warning: None, name: format!("{} edited", t.name.trim_end_matches(" edited")), ..t }));
                }
                Err(Ended::Cancelled) => "Cancelled. Nothing was saved.".into(),
                Err(Ended::Failed(e)) => {
                    log::write(format_args!("Edit: {e}"));
                    format!("The video couldn't be made: {e}")
                }
            };
            let _ = weak.upgrade_in_event_loop(move |u| {
                u.set_saving(false);
                u.set_message(trouble.into());
                u.invoke_saving_ended();
            });
        });
        let weak = Rc::downgrade(self);
        self.ui.on_saving_ended(move || _ = weak.upgrade().map(|a| a.saving.borrow_mut().take()));
    }
}

fn say(u: &EditWindow, long: f64) {
    u.set_keeping(format!("Keeping {} of {}", clock(f64::from(u.get_to() - u.get_from()) * long), clock(long)).into());
    u.set_clock(format!("Now at {}", clock(f64::from(u.get_now()) * long)).into());
}
