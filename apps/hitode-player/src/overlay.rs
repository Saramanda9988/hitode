//! In-game macOS overlay modeled after `adv-launcher`:
//! - Pause button (`pause.fill`) sits in the window title bar (`NSTitlebarAccessoryViewController`)
//!   alongside `⌘.` in the app menu so nothing covers the game during play.
//! - Opening the pause menu pauses the game and shows a centered modal card over a dimmed scrim.
//! - An optional top-left FPS / performance HUD polls `Session::fps` and `Session::frame_intervals`
//!   and can be clicked (or toggled via `⌥⌘F`) between a compact `60 FPS` pill and a detailed card
//!   with frame-time sparkline, average ms, and p99 ms.

use crate::cli::{Playback, UPSCALERS};
use crate::l10n::{Language, Strings};
use adv_shell::{Scaling, Session, Upscaler, window::GameView};
use block2::RcBlock;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::{Retained, Weak},
    runtime::{AnyObject, Bool, ProtocolObject, Sel},
    sel,
};
use objc2_app_kit::*;
use objc2_foundation::{
    NSArray, NSObject, NSObjectProtocol, NSPoint, NSRect, NSRunLoop, NSRunLoopCommonModes, NSSize,
    NSString, NSTimer, NSURL,
};
use std::{
    cell::{Cell, OnceCell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

const SCALING_SEGMENTS: [Scaling; 3] = [Scaling::Integer, Scaling::Fit, Scaling::Stretch];
const CARD_WIDTH: f64 = 320.0;
const PAUSE_CARD_HEIGHT: f64 = 466.0;
const CONFIRM_CARD_HEIGHT: f64 = 148.0;
const PERF_COMPACT_W: f64 = 74.0;
const PERF_COMPACT_H: f64 = 24.0;
const PERF_EXPANDED_W: f64 = 172.0;
const PERF_EXPANDED_H: f64 = 110.0;
const PERF_MARGIN: f64 = 12.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModalView {
    Closed,
    Pause,
    ConfirmQuit,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct FrameStats {
    fps: f64,
    avg_ms: Option<f64>,
    p99_ms: Option<f64>,
}

fn compute_frame_stats(intervals: &[f32], fallback_fps: f64) -> FrameStats {
    if intervals.is_empty() {
        return FrameStats {
            fps: if fallback_fps.is_finite() && fallback_fps >= 0.0 {
                fallback_fps
            } else {
                0.0
            },
            avg_ms: None,
            p99_ms: None,
        };
    }
    let mut valid: Vec<f64> = intervals
        .iter()
        .map(|&v| f64::from(v))
        .filter(|v| v.is_finite() && *v > 0.0)
        .collect();
    if valid.is_empty() {
        return FrameStats {
            fps: fallback_fps.max(0.0),
            avg_ms: None,
            p99_ms: None,
        };
    }
    let avg = valid.iter().sum::<f64>() / valid.len() as f64;
    valid.sort_by(f64::total_cmp);
    let idx = ((valid.len() as f64) * 0.99).floor() as usize;
    let p99 = valid[idx.min(valid.len() - 1)];
    let fps = if avg > 0.0 {
        1000.0 / avg
    } else {
        fallback_fps
    };
    FrameStats {
        fps,
        avg_ms: Some(avg),
        p99_ms: Some(p99),
    }
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

fn top_rect(parent_h: f64, x: f64, top: f64, w: f64, h: f64) -> NSRect {
    rect(x, parent_h - top - h, w, h)
}

fn disc_filename(path: &Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn make_label(
    mtm: MainThreadMarker,
    text: &str,
    size: f64,
    weight: NSFontWeight,
    color: &NSColor,
    mono_digits: bool,
) -> Retained<NSTextField> {
    let field = NSTextField::labelWithString(&NSString::from_str(text), mtm);
    let font = if mono_digits {
        NSFont::monospacedDigitSystemFontOfSize_weight(size, weight)
    } else {
        NSFont::systemFontOfSize_weight(size, weight)
    };
    field.setFont(Some(&font));
    field.setTextColor(Some(color));
    field.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    field
}

fn add_separator(parent: &NSView, top: f64, parent_h: f64, width: f64) {
    let sep = NSBox::initWithFrame(
        NSBox::alloc(parent.mtm()),
        top_rect(parent_h, 0.0, top, width, 1.0),
    );
    sep.setBoxType(NSBoxType::Separator);
    parent.addSubview(&sep);
}

fn card_surface(parent: &NSView, frame: NSRect, radius: f64) -> Retained<NSVisualEffectView> {
    let view = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(parent.mtm()), frame);
    view.setMaterial(NSVisualEffectMaterial::Popover);
    view.setBlendingMode(NSVisualEffectBlendingMode::WithinWindow);
    view.setState(NSVisualEffectState::Active);
    view.setWantsLayer(true);
    if let Some(layer) = view.layer() {
        layer.setCornerRadius(radius);
        layer.setMasksToBounds(true);
    }
    parent.addSubview(&view);
    view
}

// ---------------------------------------------------------------------------
// Custom NSView: Dimmed modal backdrop catching Escape and outside clicks.
// ---------------------------------------------------------------------------

struct ScrimState {
    controller: OnceCell<Weak<Controller>>,
}

define_class!(
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = ScrimState]
    struct ScrimView;

    unsafe impl NSObjectProtocol for ScrimView {}

    impl ScrimView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, dirty: NSRect) {
            let color = NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.55);
            color.setFill();
            NSBezierPath::fillRect(dirty);
        }

        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            if event.keyCode() == 53
                && let Some(controller) = self.ivars().controller.get().and_then(Weak::load)
            {
                controller.dismiss_modal();
            }
        }

        #[unsafe(method(cancelOperation:))]
        fn cancel_operation(&self, _sender: Option<&AnyObject>) {
            if let Some(controller) = self.ivars().controller.get().and_then(Weak::load) {
                controller.dismiss_modal();
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let point = self.convertPoint_fromView(event.locationInWindow(), None);
            if let Some(controller) = self.ivars().controller.get().and_then(Weak::load) {
                controller.handle_scrim_click(point);
            }
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, _event: &NSEvent) {}

        #[unsafe(method(otherMouseDown:))]
        fn other_mouse_down(&self, _event: &NSEvent) {}

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, _event: &NSEvent) {}
    }
);

impl ScrimView {
    fn new(mtm: MainThreadMarker, frame: NSRect, controller: Weak<Controller>) -> Retained<Self> {
        let state = ScrimState {
            controller: OnceCell::new(),
        };
        let _ = state.controller.set(controller);
        let allocated = Self::alloc(mtm).set_ivars(state);
        unsafe { msg_send![super(allocated), initWithFrame: frame] }
    }
}

// ---------------------------------------------------------------------------
// Custom NSView: Top-left FPS / Performance HUD (compact pill <-> detailed card).
// ---------------------------------------------------------------------------

struct PerfData {
    expanded: bool,
    intervals: Vec<f32>,
}

struct PerfHudIvars {
    controller: OnceCell<Weak<Controller>>,
    data: RefCell<PerfData>,
    compact_label: OnceCell<Retained<NSTextField>>,
    big_fps: OnceCell<Retained<NSTextField>>,
    unit_fps: OnceCell<Retained<NSTextField>>,
    avg_name: OnceCell<Retained<NSTextField>>,
    avg_value: OnceCell<Retained<NSTextField>>,
    p99_name: OnceCell<Retained<NSTextField>>,
    p99_value: OnceCell<Retained<NSTextField>>,
}

define_class!(
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[ivars = PerfHudIvars]
    struct PerfHudView;

    unsafe impl NSObjectProtocol for PerfHudView {}

    impl PerfHudView {
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            let bounds = self.bounds();
            let data = self.ivars().data.borrow();
            let radius = if data.expanded { 8.0 } else { 6.0 };
            let alpha = if data.expanded { 0.72 } else { 0.62 };

            let bg = NSColor::colorWithSRGBRed_green_blue_alpha(0.03, 0.03, 0.04, alpha);
            bg.setFill();
            let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                bounds, radius, radius,
            );
            path.fill();

            let stroke_rect = rect(
                bounds.origin.x + 0.5,
                bounds.origin.y + 0.5,
                (bounds.size.width - 1.0).max(0.0),
                (bounds.size.height - 1.0).max(0.0),
            );
            let border = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.14);
            border.setStroke();
            let border_path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
                stroke_rect,
                radius,
                radius,
            );
            border_path.setLineWidth(1.0);
            border_path.stroke();

            if data.expanded {
                let gx = 10.0;
                let gy = 44.0;
                let gw = PERF_EXPANDED_W - 20.0;
                let gh = 28.0;
                let max_ms = data
                    .intervals
                    .iter()
                    .copied()
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .fold(0.0_f64, |acc, v| acc.max(f64::from(v)));
                let top_ms = (max_ms * 1.15).clamp(33.4, 100.0);
                let y_for = |ms: f64| gy + (ms.min(top_ms) / top_ms) * gh;

                // 60 Hz (16.67 ms) dashed reference line.
                let ref_y = y_for(1000.0 / 60.0);
                let ref_line = NSBezierPath::bezierPath();
                ref_line.moveToPoint(NSPoint::new(gx, ref_y));
                ref_line.lineToPoint(NSPoint::new(gx + gw, ref_y));
                ref_line.setLineWidth(1.0);
                let dash: [f64; 2] = [2.0, 3.0];
                unsafe { ref_line.setLineDash_count_phase(dash.as_ptr(), 2, 0.0) };
                NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.22).setStroke();
                ref_line.stroke();

                if data.intervals.len() >= 2 {
                    let line = NSBezierPath::bezierPath();
                    line.setLineWidth(1.4);
                    line.setLineJoinStyle(NSLineJoinStyle::Round);
                    let denom = (data.intervals.len() - 1) as f64;
                    for (i, &ms) in data.intervals.iter().enumerate() {
                        let px = gx + (i as f64 / denom) * gw;
                        let py = y_for(f64::from(ms.max(0.0)));
                        let pt = NSPoint::new(px, py);
                        if i == 0 {
                            line.moveToPoint(pt);
                        } else {
                            line.lineToPoint(pt);
                        }
                    }
                    NSColor::colorWithSRGBRed_green_blue_alpha(0.561, 0.827, 0.651, 1.0)
                        .setStroke();
                    line.stroke();
                }
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, _event: &NSEvent) {
            if let Some(controller) = self.ivars().controller.get().and_then(Weak::load) {
                controller.toggle_perf_detail();
            }
        }
    }
);

impl PerfHudView {
    fn new(
        parent: &NSView,
        controller: Weak<Controller>,
        strings: &'static Strings,
    ) -> Retained<Self> {
        let mtm = parent.mtm();
        let bounds = parent.bounds().size;
        let frame = rect(
            PERF_MARGIN,
            bounds.height - PERF_COMPACT_H - PERF_MARGIN,
            PERF_COMPACT_W,
            PERF_COMPACT_H,
        );
        let ivars = PerfHudIvars {
            controller: OnceCell::new(),
            data: RefCell::new(PerfData {
                expanded: false,
                intervals: Vec::new(),
            }),
            compact_label: OnceCell::new(),
            big_fps: OnceCell::new(),
            unit_fps: OnceCell::new(),
            avg_name: OnceCell::new(),
            avg_value: OnceCell::new(),
            p99_name: OnceCell::new(),
            p99_value: OnceCell::new(),
        };
        let _ = ivars.controller.set(controller);
        let allocated = Self::alloc(mtm).set_ivars(ivars);
        let view: Retained<Self> = unsafe { msg_send![super(allocated), initWithFrame: frame] };
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewMaxXMargin | NSAutoresizingMaskOptions::ViewMinYMargin,
        );
        view.setToolTip(Some(&NSString::from_str(strings.perf_hud)));

        let white = NSColor::colorWithSRGBRed_green_blue_alpha(0.95, 0.95, 0.95, 1.0);
        let muted = NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.62);

        let compact = make_label(
            mtm,
            "0 FPS",
            12.0,
            unsafe { NSFontWeightMedium },
            &white,
            true,
        );
        compact.setAlignment(NSTextAlignment::Center);
        compact.setFrame(rect(4.0, 3.0, PERF_COMPACT_W - 8.0, 18.0));
        view.addSubview(&compact);

        let big_fps = make_label(
            mtm,
            "0.0",
            19.0,
            unsafe { NSFontWeightMedium },
            &white,
            true,
        );
        big_fps.setFrame(top_rect(PERF_EXPANDED_H, 10.0, 7.0, 62.0, 24.0));
        big_fps.setHidden(true);
        view.addSubview(&big_fps);

        let unit_fps = make_label(
            mtm,
            "fps",
            11.0,
            unsafe { NSFontWeightRegular },
            &muted,
            false,
        );
        unit_fps.setFrame(top_rect(PERF_EXPANDED_H, 74.0, 14.0, 30.0, 15.0));
        unit_fps.setHidden(true);
        view.addSubview(&unit_fps);

        let avg_name = make_label(
            mtm,
            strings.frame_time,
            11.0,
            unsafe { NSFontWeightRegular },
            &muted,
            false,
        );
        avg_name.setFrame(rect(10.0, 24.0, 78.0, 15.0));
        avg_name.setHidden(true);
        view.addSubview(&avg_name);

        let avg_value = make_label(
            mtm,
            "– ms",
            11.0,
            unsafe { NSFontWeightRegular },
            &white,
            true,
        );
        avg_value.setAlignment(NSTextAlignment::Right);
        avg_value.setFrame(rect(88.0, 24.0, 74.0, 15.0));
        avg_value.setHidden(true);
        view.addSubview(&avg_value);

        let p99_name = make_label(
            mtm,
            "p99",
            11.0,
            unsafe { NSFontWeightRegular },
            &muted,
            false,
        );
        p99_name.setFrame(rect(10.0, 7.0, 78.0, 15.0));
        p99_name.setHidden(true);
        view.addSubview(&p99_name);

        let p99_value = make_label(
            mtm,
            "– ms",
            11.0,
            unsafe { NSFontWeightRegular },
            &white,
            true,
        );
        p99_value.setAlignment(NSTextAlignment::Right);
        p99_value.setFrame(rect(88.0, 7.0, 74.0, 15.0));
        p99_value.setHidden(true);
        view.addSubview(&p99_value);

        let iv = view.ivars();
        let _ = iv.compact_label.set(compact);
        let _ = iv.big_fps.set(big_fps);
        let _ = iv.unit_fps.set(unit_fps);
        let _ = iv.avg_name.set(avg_name);
        let _ = iv.avg_value.set(avg_value);
        let _ = iv.p99_name.set(p99_name);
        let _ = iv.p99_value.set(p99_value);

        parent.addSubview(&view);
        view
    }

    fn set_expanded(&self, expanded: bool) {
        self.ivars().data.borrow_mut().expanded = expanded;
        if let Some(parent) = unsafe { self.superview() } {
            let h = parent.bounds().size.height;
            let (w, card_h) = if expanded {
                (PERF_EXPANDED_W, PERF_EXPANDED_H)
            } else {
                (PERF_COMPACT_W, PERF_COMPACT_H)
            };
            self.setFrame(rect(PERF_MARGIN, h - card_h - PERF_MARGIN, w, card_h));
        }
        let iv = self.ivars();
        if let Some(lbl) = iv.compact_label.get() {
            lbl.setHidden(expanded);
        }
        for cell in [
            &iv.big_fps,
            &iv.unit_fps,
            &iv.avg_name,
            &iv.avg_value,
            &iv.p99_name,
            &iv.p99_value,
        ] {
            if let Some(lbl) = cell.get() {
                lbl.setHidden(!expanded);
            }
        }
        self.setNeedsDisplay(true);
    }

    fn update(&self, stats: FrameStats, intervals: Vec<f32>) {
        let iv = self.ivars();
        let expanded = {
            let mut data = iv.data.borrow_mut();
            data.intervals = intervals;
            data.expanded
        };
        if let Some(lbl) = iv.compact_label.get() {
            let text = format!("{:.0} FPS", stats.fps);
            lbl.setStringValue(&NSString::from_str(&text));
        }
        if expanded {
            if let Some(lbl) = iv.big_fps.get() {
                lbl.setStringValue(&NSString::from_str(&format!("{:.1}", stats.fps)));
            }
            if let Some(lbl) = iv.avg_value.get() {
                let text = match stats.avg_ms {
                    Some(ms) => format!("{ms:.1} ms"),
                    None => "– ms".to_string(),
                };
                lbl.setStringValue(&NSString::from_str(&text));
            }
            if let Some(lbl) = iv.p99_value.get() {
                let text = match stats.p99_ms {
                    Some(ms) => format!("{ms:.1} ms"),
                    None => "– ms".to_string(),
                };
                lbl.setStringValue(&NSString::from_str(&text));
            }
            self.setNeedsDisplay(true);
        }
    }
}

// ---------------------------------------------------------------------------
// Main overlay controller & HUD hierarchy
// ---------------------------------------------------------------------------

struct Hud {
    titlebar_accessory: Option<Retained<NSTitlebarAccessoryViewController>>,
    perf_hud: Retained<PerfHudView>,
    scrim: Retained<ScrimView>,
    pause_card: Retained<NSVisualEffectView>,
    confirm_card: Retained<NSVisualEffectView>,
    session_label: Retained<NSTextField>,
    filter: Retained<NSPopUpButton>,
    mute: Retained<NSButton>,
    slider: Retained<NSSlider>,
    fps_switch: Retained<NSSwitch>,
    disc_value: Retained<NSTextField>,
    text_bar: Retained<NSVisualEffectView>,
    text_input: Retained<NSTextField>,
    quitting_bar: Retained<NSVisualEffectView>,
    quitting_label: Retained<NSTextField>,
    quitting_secondary: Retained<NSButton>,
    fps_menu_item: Option<Retained<NSMenuItem>>,
    perf_detail_menu_item: Option<Retained<NSMenuItem>>,
}

pub(crate) struct State {
    view: Retained<GameView>,
    session: Rc<Session>,
    exe: PathBuf,
    strings: &'static Strings,
    started_at: Instant,
    hud: OnceCell<Hud>,
    modal: Cell<ModalView>,
    show_fps: Cell<bool>,
    perf_expanded: Cell<bool>,
    perf_timer: RefCell<Option<Retained<NSTimer>>>,
    last_audible: Cell<u8>,
    force_ask: Cell<bool>,
    asked: Cell<Option<Instant>>,
}

define_class!(
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = State]
    pub(crate) struct Controller;

    unsafe impl NSObjectProtocol for Controller {}

    unsafe impl NSWindowDelegate for Controller {
        #[unsafe(method(windowShouldClose:))]
        fn window_should_close(&self, _sender: &NSWindow) -> bool {
            self.close_game();
            false
        }

        #[unsafe(method(windowDidBecomeKey:))]
        fn became_key(&self, _sender: &objc2_foundation::NSNotification) {
            self.restore_focus();
        }

        #[unsafe(method(windowDidResignKey:))]
        fn resigned(&self, _sender: &objc2_foundation::NSNotification) {
            self.ivars().session.resign_key();
        }

        #[unsafe(method(windowDidEnterFullScreen:))]
        fn entered_fullscreen(&self, _sender: &objc2_foundation::NSNotification) {
            self.restore_focus();
        }

        #[unsafe(method(windowDidExitFullScreen:))]
        fn exited_fullscreen(&self, _sender: &objc2_foundation::NSNotification) {
            self.restore_focus();
        }
    }

    unsafe impl NSApplicationDelegate for Controller {
        #[unsafe(method(applicationShouldTerminate:))]
        fn should_terminate(&self, _sender: &NSApplication) -> NSApplicationTerminateReply {
            self.close_game();
            // Keep accepting close gestures. The completion callback ends app.run().
            NSApplicationTerminateReply::TerminateCancel
        }

        #[unsafe(method(applicationDidBecomeActive:))]
        fn became_active(&self, _sender: &objc2_foundation::NSNotification) {
            if let Some(window) = self.ivars().view.window()
                && window.isKeyWindow()
            {
                self.restore_focus();
            }
        }
    }

    unsafe impl NSControlTextEditingDelegate for Controller {
        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn text_view_command(
            &self,
            _control: &NSControl,
            _text_view: &NSTextView,
            command: Sel,
        ) -> Bool {
            if command == sel!(cancelOperation:) {
                self.close_text_bar();
                return Bool::YES;
            }
            if command == sel!(insertNewline:) {
                self.send_text_now();
                return Bool::YES;
            }
            Bool::NO
        }
    }

    unsafe impl NSTextFieldDelegate for Controller {}

    impl Controller {
        #[unsafe(method(playerQuit:))]
        fn quit(&self, _sender: &AnyObject) {
            self.close_game();
        }

        #[unsafe(method(playerForceQuit:))]
        fn force_quit(&self, _sender: &AnyObject) {
            self.ivars().session.force_close();
        }

        #[unsafe(method(playerTogglePause:))]
        fn toggle_pause(&self, _sender: &AnyObject) {
            if !self.hud().text_bar.isHidden() {
                self.close_text_bar();
                return;
            }
            if self.ivars().modal.get() == ModalView::Closed {
                self.set_modal(ModalView::Pause);
            } else {
                self.set_modal(ModalView::Closed);
            }
        }

        #[unsafe(method(playerResume:))]
        fn resume(&self, _sender: &AnyObject) {
            self.set_modal(ModalView::Closed);
        }

        #[unsafe(method(playerOpenQuitConfirm:))]
        fn open_quit_confirm(&self, _sender: &AnyObject) {
            self.set_modal(ModalView::ConfirmQuit);
        }

        #[unsafe(method(playerBackToPause:))]
        fn back_to_pause(&self, _sender: &AnyObject) {
            self.set_modal(ModalView::Pause);
        }

        #[unsafe(method(playerConfirmQuit:))]
        fn confirm_quit(&self, _sender: &AnyObject) {
            self.set_modal(ModalView::Closed);
            self.request_graceful_close();
        }

        #[unsafe(method(playerFilter:))]
        fn filter(&self, sender: &NSPopUpButton) {
            self.select_filter(sender.indexOfSelectedItem());
        }

        #[unsafe(method(playerFilterShortcut:))]
        fn filter_shortcut(&self, sender: &NSMenuItem) {
            self.select_filter(sender.tag());
        }

        #[unsafe(method(playerScaling:))]
        fn scaling(&self, sender: &NSSegmentedControl) {
            let idx = sender.selectedSegment();
            if let Some(&mode) = SCALING_SEGMENTS.get(idx as usize) {
                self.ivars().session.set_scaling(mode);
            }
        }

        #[unsafe(method(playerFastForward:))]
        fn fast_forward(&self, sender: &NSSegmentedControl) {
            self.ivars()
                .session
                .set_fast_forward_toggle(sender.selectedSegment() == 1);
        }

        #[unsafe(method(playerMute:))]
        fn toggle_mute(&self, _sender: &AnyObject) {
            let volume = if self.hud().slider.integerValue() == 0 {
                self.ivars().last_audible.get()
            } else {
                0
            };
            self.volume(volume);
            if self.ivars().modal.get() == ModalView::Closed {
                self.focus_game();
            }
        }

        #[unsafe(method(playerVolume:))]
        fn move_slider(&self, sender: &NSSlider) {
            self.volume(sender.integerValue().clamp(0, 100) as u8);
        }

        #[unsafe(method(playerFpsSwitch:))]
        fn fps_switch(&self, sender: &NSSwitch) {
            self.set_show_fps(sender.state() == NSControlStateValueOn);
        }

        #[unsafe(method(playerToggleFpsMenu:))]
        fn toggle_fps_menu(&self, _sender: &AnyObject) {
            self.set_show_fps(!self.ivars().show_fps.get());
        }

        #[unsafe(method(playerTogglePerfDetail:))]
        fn toggle_perf_detail_action(&self, _sender: &AnyObject) {
            if !self.ivars().show_fps.get() {
                self.set_show_fps(true);
            }
            self.toggle_perf_detail();
        }

        #[unsafe(method(playerPerfTick:))]
        fn perf_tick(&self, _timer: &NSTimer) {
            self.sample_perf();
        }

        #[unsafe(method(playerDisc:))]
        fn open_disc(&self, _sender: &AnyObject) {
            let Some(window) = self.ivars().view.window() else {
                return;
            };
            if window.attachedSheet().is_some() {
                return;
            }
            let panel = NSOpenPanel::openPanel(self.mtm());
            panel.setTitle(Some(&NSString::from_str(
                self.ivars().strings.mount_disc_title,
            )));
            panel.setCanChooseFiles(true);
            panel.setCanChooseDirectories(false);
            panel.setAllowsMultipleSelection(false);
            let selected = panel.clone();
            let session = Rc::downgrade(&self.ivars().session);
            let disc_label = self.hud().disc_value.clone();
            let complete = RcBlock::new(move |response: isize| {
                if response == NSModalResponseOK
                    && let Some(session) = session.upgrade()
                    && let Some(path) = selected.URL().and_then(|url| url.path())
                {
                    let buf = PathBuf::from(path.to_string());
                    disc_label.setStringValue(&NSString::from_str(&disc_filename(&buf)));
                    let reply = session.change_disc('D', buf);
                    // The execution thread needs the UI run loop to deliver the change.
                    std::thread::spawn(move || {
                        match reply.recv_timeout(Duration::from_secs(10)) {
                            Ok(Ok(())) => {}
                            Ok(Err(e)) => eprintln!("hitode-player: disc change failed: {e}"),
                            Err(e) => {
                                eprintln!("hitode-player: no disc change confirmation: {e}")
                            }
                        }
                    });
                }
            });
            // NSOpenPanel copies the completion block for the lifetime of the sheet.
            unsafe {
                let _: () = msg_send![
                    &*panel,
                    beginSheetModalForWindow: &*window,
                    completionHandler: &*complete
                ];
            }
        }

        #[unsafe(method(playerRevealFinder:))]
        fn reveal_in_finder(&self, _sender: &AnyObject) {
            let path = NSString::from_str(&self.ivars().exe.to_string_lossy());
            let url = NSURL::fileURLWithPath(&path);
            let urls = NSArray::from_slice(&[&*url]);
            NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&urls);
        }

        #[unsafe(method(playerOpenTextBar:))]
        fn open_text_bar(&self, _sender: &AnyObject) {
            self.set_modal(ModalView::Closed);
            let hud = self.hud();
            hud.text_bar.setHidden(false);
            if let Some(window) = self.ivars().view.window() {
                window.makeFirstResponder(Some(&*hud.text_input));
            }
        }

        #[unsafe(method(playerCloseTextBar:))]
        fn close_text_bar_action(&self, _sender: &AnyObject) {
            self.close_text_bar();
        }

        #[unsafe(method(playerSendText:))]
        fn send_text_action(&self, _sender: &AnyObject) {
            self.send_text_now();
        }

        #[unsafe(method(playerQuittingSecondary:))]
        fn quitting_secondary(&self, _sender: &AnyObject) {
            if self.ivars().force_ask.get() {
                self.set_force_ask(false);
            } else {
                self.hide_quitting_bar();
            }
            self.focus_game();
        }

        #[unsafe(method(playerQuittingForce:))]
        fn quitting_force(&self, _sender: &AnyObject) {
            if self.ivars().force_ask.get() {
                self.ivars().session.force_close();
            } else {
                self.set_force_ask(true);
            }
        }
    }
);

impl Controller {
    #[allow(clippy::too_many_arguments)]
    pub fn install(
        window: &NSWindow,
        parent: &NSView,
        view: Retained<GameView>,
        menu: &NSMenu,
        session: Rc<Session>,
        playback: Playback,
        title: &str,
        exe: PathBuf,
        initial_disc: Option<PathBuf>,
        lang: Option<&str>,
    ) -> Retained<Self> {
        let strings = Language::detect(lang).strings();
        let allocated = Self::alloc(parent.mtm()).set_ivars(State {
            view,
            session,
            exe,
            strings,
            started_at: Instant::now(),
            hud: OnceCell::new(),
            modal: Cell::new(ModalView::Closed),
            show_fps: Cell::new(playback.show_fps),
            perf_expanded: Cell::new(false),
            perf_timer: RefCell::new(None),
            last_audible: Cell::new(if playback.volume == 0 {
                100
            } else {
                playback.volume
            }),
            force_ask: Cell::new(false),
            asked: Cell::new(None),
        });
        let target: Retained<Self> = unsafe { msg_send![super(allocated), init] };
        let (fps_menu_item, perf_detail_menu_item) = target.install_menus(menu, playback);
        let hud = target.build_hud(
            window,
            parent,
            Weak::from_retained(&target),
            playback,
            title,
            initial_disc.as_ref(),
            fps_menu_item,
            perf_detail_menu_item,
        );
        assert!(target.ivars().hud.set(hud).is_ok());
        target.sync_perf_timer();
        target
    }

    pub fn shutdown(&self) {
        if let Some(timer) = self.ivars().perf_timer.borrow_mut().take() {
            timer.invalidate();
        }
        if let Some(hud) = self.ivars().hud.get() {
            unsafe { hud.text_input.setDelegate(None) };
            if let Some(accessory) = &hud.titlebar_accessory {
                accessory.removeFromParentViewController();
            }
        }
    }

    fn hud(&self) -> &Hud {
        self.ivars()
            .hud
            .get()
            .expect("HUD installed before event delivery")
    }

    fn focus_game(&self) {
        let view = &self.ivars().view;
        if let Some(window) = view.window() {
            window.makeFirstResponder(Some(view));
        }
    }

    fn restore_focus(&self) {
        let Some(window) = self.ivars().view.window() else {
            return;
        };
        if window.attachedSheet().is_some() {
            return;
        }
        let Some(hud) = self.ivars().hud.get() else {
            self.focus_game();
            return;
        };
        if self.ivars().modal.get() != ModalView::Closed {
            window.makeFirstResponder(Some(&*hud.scrim));
        } else if !hud.text_bar.isHidden() {
            window.makeFirstResponder(Some(&*hud.text_input));
        } else {
            self.focus_game();
        }
    }

    fn set_modal(&self, next: ModalView) {
        let prev = self.ivars().modal.replace(next);
        let hud = self.hud();
        let open = next != ModalView::Closed;

        if open {
            self.hide_quitting_bar();
            hud.text_bar.setHidden(true);
            let mins = self.ivars().started_at.elapsed().as_secs() / 60;
            hud.session_label.setStringValue(&NSString::from_str(
                &self.ivars().strings.session_minutes(mins),
            ));
            if let Some(window) = self.ivars().view.window() {
                let size = self.ivars().view.bounds().size;
                let need_w = CARD_WIDTH + 32.0;
                let need_h = PAUSE_CARD_HEIGHT + 24.0;
                if size.width < need_w || size.height < need_h {
                    window.setContentSize(NSSize::new(
                        size.width.max(need_w),
                        size.height.max(need_h),
                    ));
                }
            }
        }

        hud.scrim.setHidden(!open);
        hud.pause_card.setHidden(next != ModalView::Pause);
        hud.confirm_card.setHidden(next != ModalView::ConfirmQuit);

        if open != (prev != ModalView::Closed) {
            self.ivars().session.set_paused(open);
        }

        if open {
            if let Some(window) = self.ivars().view.window() {
                window.makeFirstResponder(Some(&*hud.scrim));
            }
        } else {
            self.focus_game();
        }
    }

    fn dismiss_modal(&self) {
        match self.ivars().modal.get() {
            ModalView::ConfirmQuit => self.set_modal(ModalView::Pause),
            ModalView::Pause => self.set_modal(ModalView::Closed),
            ModalView::Closed => {}
        }
    }

    fn handle_scrim_click(&self, point: NSPoint) {
        let hud = self.hud();
        let active_card = match self.ivars().modal.get() {
            ModalView::Pause => &hud.pause_card,
            ModalView::ConfirmQuit => &hud.confirm_card,
            ModalView::Closed => return,
        };
        let f = active_card.frame();
        let inside = point.x >= f.origin.x
            && point.x <= f.origin.x + f.size.width
            && point.y >= f.origin.y
            && point.y <= f.origin.y + f.size.height;
        if !inside {
            self.dismiss_modal();
        }
    }

    fn close_text_bar(&self) {
        let hud = self.hud();
        hud.text_bar.setHidden(true);
        hud.text_input.setStringValue(&NSString::from_str(""));
        self.focus_game();
    }

    fn send_text_now(&self) {
        let hud = self.hud();
        let text = hud.text_input.stringValue().to_string();
        hud.text_input.setStringValue(&NSString::from_str(""));
        hud.text_bar.setHidden(true);
        if !text.is_empty() {
            let _ = self.ivars().session.post_text(&text);
        }
        self.focus_game();
    }

    fn show_quitting_bar(&self) {
        self.set_force_ask(false);
        self.hud().quitting_bar.setHidden(false);
    }

    fn hide_quitting_bar(&self) {
        self.set_force_ask(false);
        self.hud().quitting_bar.setHidden(true);
    }

    fn set_force_ask(&self, ask: bool) {
        self.ivars().force_ask.set(ask);
        let hud = self.hud();
        let s = self.ivars().strings;
        hud.quitting_label
            .setStringValue(&NSString::from_str(if ask {
                s.force_quit_confirm
            } else {
                s.confirm_exit_in_game
            }));
        hud.quitting_secondary.setTitle(&NSString::from_str(if ask {
            s.cancel
        } else {
            s.back_to_game
        }));
    }

    fn request_graceful_close(&self) {
        self.ivars().asked.set(Some(Instant::now()));
        self.show_quitting_bar();
        self.ivars().session.request_close();
    }

    fn close_game(&self) {
        if self.ivars().modal.get() != ModalView::Closed {
            self.set_modal(ModalView::Closed);
        }
        // Match adv-launcher's close.rs: ignore accidental double clicks and let a
        // later close ask again after the guest's own prompt has been dismissed.
        let now = Instant::now();
        if let Some(asked) = self.ivars().asked.get() {
            let elapsed = now.duration_since(asked);
            if elapsed < Duration::from_secs_f64(NSEvent::doubleClickInterval().min(1.0)) {
                return;
            }
            if elapsed <= Duration::from_secs(3) {
                self.ivars().session.force_close();
                return;
            }
        }
        self.request_graceful_close();
    }

    fn select_filter(&self, index: isize) {
        if let Some(&(_, filter)) = UPSCALERS.get(index as usize) {
            self.hud().filter.selectItemAtIndex(index);
            self.ivars().session.set_upscaler(filter);
        }
        if self.ivars().modal.get() == ModalView::Closed {
            self.focus_game();
        }
    }

    fn volume(&self, volume: u8) {
        if volume > 0 {
            self.ivars().last_audible.set(volume);
        }
        self.ivars().session.set_volume(volume);
        let hud = self.hud();
        hud.slider.setIntegerValue(volume.into());
        self.update_mute_button(&hud.mute, volume == 0);
    }

    fn update_mute_button(&self, button: &NSButton, muted: bool) {
        let s = self.ivars().strings;
        let symbol = if muted {
            "speaker.slash.fill"
        } else {
            "speaker.wave.2.fill"
        };
        if let Some(image) = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str(symbol),
            Some(&NSString::from_str(if muted { s.unmute } else { s.mute })),
        ) {
            button.setImage(Some(&image));
            button.setTitle(&NSString::from_str(""));
        } else {
            button.setTitle(&NSString::from_str(if muted { "🔇" } else { "🔊" }));
        }
        let tint = if muted {
            NSColor::systemRedColor()
        } else {
            NSColor::secondaryLabelColor()
        };
        button.setContentTintColor(Some(&tint));
        button.setToolTip(Some(&NSString::from_str(if muted {
            s.unmute
        } else {
            s.mute
        })));
    }

    fn set_show_fps(&self, show: bool) {
        self.ivars().show_fps.set(show);
        let hud = self.hud();
        hud.perf_hud.setHidden(!show);
        hud.fps_switch.setState(if show {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        if let Some(item) = &hud.fps_menu_item {
            item.setState(if show {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }
        self.sync_perf_timer();
        if show {
            self.sample_perf();
        }
    }

    fn toggle_perf_detail(&self) {
        let next = !self.ivars().perf_expanded.get();
        self.ivars().perf_expanded.set(next);
        let hud = self.hud();
        hud.perf_hud.set_expanded(next);
        if let Some(item) = &hud.perf_detail_menu_item {
            item.setState(if next {
                NSControlStateValueOn
            } else {
                NSControlStateValueOff
            });
        }
        self.sync_perf_timer();
        self.sample_perf();
        if self.ivars().modal.get() == ModalView::Closed {
            self.focus_game();
        }
    }

    fn sync_perf_timer(&self) {
        if let Some(timer) = self.ivars().perf_timer.borrow_mut().take() {
            timer.invalidate();
        }
        if !self.ivars().show_fps.get() {
            return;
        }
        let interval = if self.ivars().perf_expanded.get() {
            0.25
        } else {
            0.5
        };
        // SAFETY: self implements playerPerfTick: and shutdown() invalidates the timer.
        let timer = unsafe {
            NSTimer::timerWithTimeInterval_target_selector_userInfo_repeats(
                interval,
                self,
                sel!(playerPerfTick:),
                None,
                true,
            )
        };
        unsafe {
            NSRunLoop::currentRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
        }
        *self.ivars().perf_timer.borrow_mut() = Some(timer);
    }

    fn sample_perf(&self) {
        if !self.ivars().show_fps.get() {
            return;
        }
        let session = &self.ivars().session;
        let intervals = if self.ivars().perf_expanded.get() {
            session.frame_intervals()
        } else {
            Vec::new()
        };
        let stats = compute_frame_stats(&intervals, session.fps());
        self.hud().perf_hud.update(stats, intervals);
    }

    fn button(
        &self,
        parent: &NSView,
        title: &str,
        action: Sel,
        frame: NSRect,
    ) -> Retained<NSButton> {
        let button = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(title),
                Some(self),
                Some(action),
                self.mtm(),
            )
        };
        button.setFrame(frame);
        parent.addSubview(&button);
        button
    }

    fn row_action_button(
        &self,
        parent: &NSView,
        title: &str,
        action: Sel,
        frame: NSRect,
        danger: bool,
    ) -> Retained<NSButton> {
        let button = self.button(parent, title, action, frame);
        button.setBordered(false);
        button.setAlignment(NSTextAlignment::Left);
        button.setFont(Some(&NSFont::systemFontOfSize_weight(
            13.0,
            if danger {
                unsafe { NSFontWeightMedium }
            } else {
                unsafe { NSFontWeightRegular }
            },
        )));
        if danger {
            button.setContentTintColor(Some(&NSColor::systemRedColor()));
        }
        button
    }

    fn install_titlebar_pause(
        &self,
        window: &NSWindow,
    ) -> Option<Retained<NSTitlebarAccessoryViewController>> {
        let mtm = self.mtm();
        let s = self.ivars().strings;
        let button = if let Some(image) =
            NSImage::imageWithSystemSymbolName_accessibilityDescription(
                &NSString::from_str("pause.fill"),
                Some(&NSString::from_str(s.pause)),
            ) {
            unsafe {
                NSButton::buttonWithImage_target_action(
                    &image,
                    Some(self),
                    Some(sel!(playerTogglePause:)),
                    mtm,
                )
            }
        } else {
            unsafe {
                NSButton::buttonWithTitle_target_action(
                    &NSString::from_str("⏸"),
                    Some(self),
                    Some(sel!(playerTogglePause:)),
                    mtm,
                )
            }
        };
        button.setBordered(false);
        button.setRefusesFirstResponder(true);
        button.setFrame(rect(0.0, 0.0, 40.0, 28.0));
        button.setToolTip(Some(&NSString::from_str(s.pause_tooltip)));
        let accessory = NSTitlebarAccessoryViewController::new(mtm);
        accessory.setView(&button);
        accessory.setLayoutAttribute(NSLayoutAttribute::Right);
        window.addTitlebarAccessoryViewController(&accessory);
        Some(accessory)
    }

    #[allow(clippy::too_many_arguments)]
    fn build_hud(
        &self,
        window: &NSWindow,
        parent: &NSView,
        weak: Weak<Self>,
        initial: Playback,
        title: &str,
        initial_disc: Option<&PathBuf>,
        fps_menu_item: Option<Retained<NSMenuItem>>,
        perf_detail_menu_item: Option<Retained<NSMenuItem>>,
    ) -> Hud {
        let mtm = self.mtm();
        let s = self.ivars().strings;
        let bounds = parent.bounds();

        let titlebar_accessory = self.install_titlebar_pause(window);

        // 1. Top-left FPS / Performance HUD
        let perf_hud = PerfHudView::new(parent, weak.clone(), s);
        perf_hud.setHidden(!initial.show_fps);

        // 2. Bottom-center Quitting Bar
        let quit_w = 396.0;
        let quit_h = 42.0;
        let quitting_bar = card_surface(
            parent,
            rect((bounds.size.width - quit_w) * 0.5, 16.0, quit_w, quit_h),
            12.0,
        );
        quitting_bar.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewMinXMargin
                | NSAutoresizingMaskOptions::ViewMaxXMargin
                | NSAutoresizingMaskOptions::ViewMaxYMargin,
        );
        quitting_bar.setHidden(true);

        let quitting_label = make_label(
            mtm,
            s.confirm_exit_in_game,
            13.0,
            unsafe { NSFontWeightRegular },
            &NSColor::labelColor(),
            false,
        );
        quitting_label.setFrame(rect(14.0, 12.0, 196.0, 18.0));
        quitting_bar.addSubview(&quitting_label);

        let quitting_secondary = self.button(
            &quitting_bar,
            s.back_to_game,
            sel!(playerQuittingSecondary:),
            rect(214.0, 7.0, 86.0, 28.0),
        );
        let quitting_force = self.button(
            &quitting_bar,
            s.force_quit,
            sel!(playerQuittingForce:),
            rect(304.0, 7.0, 82.0, 28.0),
        );
        quitting_force.setBezelColor(Some(&NSColor::systemRedColor()));

        // 3. Bottom-center Floating Text Input Bar
        let tb_w = 408.0;
        let tb_h = 46.0;
        let text_bar = card_surface(
            parent,
            rect((bounds.size.width - tb_w) * 0.5, 16.0, tb_w, tb_h),
            12.0,
        );
        text_bar.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewMinXMargin
                | NSAutoresizingMaskOptions::ViewMaxXMargin
                | NSAutoresizingMaskOptions::ViewMaxYMargin,
        );
        text_bar.setHidden(true);

        let text_input = NSTextField::textFieldWithString(&NSString::from_str(""), mtm);
        text_input.setFrame(rect(12.0, 10.0, 244.0, 26.0));
        text_input.setPlaceholderString(Some(&NSString::from_str(s.send_text_placeholder)));
        unsafe { text_input.setDelegate(Some(ProtocolObject::from_ref(self))) };
        text_bar.addSubview(&text_input);

        self.button(
            &text_bar,
            s.cancel,
            sel!(playerCloseTextBar:),
            rect(262.0, 8.0, 66.0, 30.0),
        );
        let send_btn = self.button(
            &text_bar,
            s.send,
            sel!(playerSendText:),
            rect(332.0, 8.0, 64.0, 30.0),
        );
        send_btn.setKeyEquivalent(&NSString::from_str("\r"));

        // 4. Full-window dimmed modal Scrim
        let scrim = ScrimView::new(mtm, bounds, weak);
        scrim.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        scrim.setHidden(true);
        parent.addSubview(&scrim);

        // 4a. Centered Main Pause Card
        let pause_frame = rect(
            (bounds.size.width - CARD_WIDTH) * 0.5,
            (bounds.size.height - PAUSE_CARD_HEIGHT) * 0.5,
            CARD_WIDTH,
            PAUSE_CARD_HEIGHT,
        );
        let pause_card = card_surface(&scrim, pause_frame, 16.0);
        pause_card.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewMinXMargin
                | NSAutoresizingMaskOptions::ViewMaxXMargin
                | NSAutoresizingMaskOptions::ViewMinYMargin
                | NSAutoresizingMaskOptions::ViewMaxYMargin,
        );

        let title_label = make_label(
            mtm,
            title,
            15.0,
            unsafe { NSFontWeightSemibold },
            &NSColor::labelColor(),
            false,
        );
        title_label.setFrame(top_rect(PAUSE_CARD_HEIGHT, 20.0, 18.0, 280.0, 20.0));
        pause_card.addSubview(&title_label);

        let session_label = make_label(
            mtm,
            &s.session_minutes(0),
            12.0,
            unsafe { NSFontWeightRegular },
            &NSColor::secondaryLabelColor(),
            false,
        );
        session_label.setFrame(top_rect(PAUSE_CARD_HEIGHT, 20.0, 40.0, 280.0, 16.0));
        pause_card.addSubview(&session_label);

        let resume = self.button(
            &pause_card,
            s.resume,
            sel!(playerResume:),
            top_rect(PAUSE_CARD_HEIGHT, 20.0, 64.0, 280.0, 32.0),
        );
        resume.setBezelColor(Some(&NSColor::controlAccentColor()));
        resume.setKeyEquivalent(&NSString::from_str("\r"));

        add_separator(&pause_card, 108.0, PAUSE_CARD_HEIGHT, CARD_WIDTH);

        // Row: Upscaler
        let up_label = make_label(
            mtm,
            s.upscaling,
            13.0,
            unsafe { NSFontWeightRegular },
            &NSColor::labelColor(),
            false,
        );
        up_label.setFrame(top_rect(PAUSE_CARD_HEIGHT, 20.0, 122.0, 110.0, 18.0));
        pause_card.addSubview(&up_label);

        let filter = unsafe {
            let popup = NSPopUpButton::initWithFrame_pullsDown(
                NSPopUpButton::alloc(mtm),
                top_rect(PAUSE_CARD_HEIGHT, 148.0, 118.0, 152.0, 26.0),
                false,
            );
            popup.setTarget(Some(self));
            popup.setAction(Some(sel!(playerFilter:)));
            popup
        };
        for (index, &(name, value)) in UPSCALERS.iter().enumerate() {
            let label = if value == Upscaler::Off { s.off } else { name };
            filter.addItemWithTitle(&NSString::from_str(label));
            if value == initial.upscaler {
                filter.selectItemAtIndex(index as isize);
            }
        }
        pause_card.addSubview(&filter);

        add_separator(&pause_card, 154.0, PAUSE_CARD_HEIGHT, CARD_WIDTH);

        // Row: Display Scaling (Segmented: Integer / Fit / Stretch)
        let scale_label = make_label(
            mtm,
            s.display,
            13.0,
            unsafe { NSFontWeightRegular },
            &NSColor::labelColor(),
            false,
        );
        scale_label.setFrame(top_rect(PAUSE_CARD_HEIGHT, 20.0, 168.0, 96.0, 18.0));
        pause_card.addSubview(&scale_label);

        let scale_titles = [
            NSString::from_str(s.scale_int),
            NSString::from_str(s.scale_fit),
            NSString::from_str(s.scale_stretch),
        ];
        let scale_refs: [&NSString; 3] = [&scale_titles[0], &scale_titles[1], &scale_titles[2]];
        let scaling = unsafe {
            NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
                &NSArray::from_slice(&scale_refs),
                NSSegmentSwitchTracking::SelectOne,
                Some(self),
                Some(sel!(playerScaling:)),
                mtm,
            )
        };
        scaling.setFrame(top_rect(PAUSE_CARD_HEIGHT, 120.0, 164.0, 180.0, 26.0));
        let scale_idx = SCALING_SEGMENTS
            .iter()
            .position(|&m| m == initial.scaling)
            .unwrap_or(1) as isize;
        scaling.setSelectedSegment(scale_idx);
        pause_card.addSubview(&scaling);

        // Row: Fast-forward key (Segmented: Hold / Toggle)
        let ff_label = make_label(
            mtm,
            s.fast_forward,
            13.0,
            unsafe { NSFontWeightRegular },
            &NSColor::labelColor(),
            false,
        );
        ff_label.setFrame(top_rect(PAUSE_CARD_HEIGHT, 20.0, 204.0, 120.0, 18.0));
        pause_card.addSubview(&ff_label);

        let ff_titles = [
            NSString::from_str(s.ff_hold),
            NSString::from_str(s.ff_toggle),
        ];
        let ff_refs: [&NSString; 2] = [&ff_titles[0], &ff_titles[1]];
        let fast_forward = unsafe {
            NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
                &NSArray::from_slice(&ff_refs),
                NSSegmentSwitchTracking::SelectOne,
                Some(self),
                Some(sel!(playerFastForward:)),
                mtm,
            )
        };
        fast_forward.setFrame(top_rect(PAUSE_CARD_HEIGHT, 168.0, 200.0, 132.0, 26.0));
        fast_forward.setSelectedSegment(if initial.toggle { 1 } else { 0 });
        pause_card.addSubview(&fast_forward);

        // Row: Volume (Mute icon + Slider)
        let vol_label = make_label(
            mtm,
            s.volume,
            13.0,
            unsafe { NSFontWeightRegular },
            &NSColor::labelColor(),
            false,
        );
        vol_label.setFrame(top_rect(PAUSE_CARD_HEIGHT, 20.0, 240.0, 84.0, 18.0));
        pause_card.addSubview(&vol_label);

        let mute = self.button(
            &pause_card,
            "",
            sel!(playerMute:),
            top_rect(PAUSE_CARD_HEIGHT, 114.0, 235.0, 28.0, 28.0),
        );
        mute.setBordered(false);
        self.update_mute_button(&mute, initial.volume == 0);

        let slider = unsafe {
            NSSlider::sliderWithTarget_action(Some(self), Some(sel!(playerVolume:)), mtm)
        };
        slider.setFrame(top_rect(PAUSE_CARD_HEIGHT, 146.0, 238.0, 154.0, 22.0));
        slider.setMinValue(0.0);
        slider.setMaxValue(100.0);
        slider.setIntegerValue(initial.volume.into());
        slider.setContinuous(true);
        pause_card.addSubview(&slider);

        // Row: Show FPS (NSSwitch)
        let fps_label = make_label(
            mtm,
            s.show_fps,
            13.0,
            unsafe { NSFontWeightRegular },
            &NSColor::labelColor(),
            false,
        );
        fps_label.setFrame(top_rect(PAUSE_CARD_HEIGHT, 20.0, 276.0, 200.0, 18.0));
        pause_card.addSubview(&fps_label);

        let fps_switch = NSSwitch::initWithFrame(
            NSSwitch::alloc(mtm),
            top_rect(PAUSE_CARD_HEIGHT, 260.0, 273.0, 40.0, 24.0),
        );
        unsafe {
            fps_switch.setTarget(Some(self));
            fps_switch.setAction(Some(sel!(playerFpsSwitch:)));
        }
        fps_switch.setState(if initial.show_fps {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        pause_card.addSubview(&fps_switch);

        add_separator(&pause_card, 308.0, PAUSE_CARD_HEIGHT, CARD_WIDTH);

        // Action row 1: Disc (D:) — place label beneath full-width button so clicking anywhere opens picker.
        let disc_text = initial_disc
            .map(|p| disc_filename(p))
            .unwrap_or_else(|| s.swap_disc.to_string());
        let disc_value = make_label(
            mtm,
            &disc_text,
            12.0,
            unsafe { NSFontWeightRegular },
            &NSColor::secondaryLabelColor(),
            false,
        );
        disc_value.setAlignment(NSTextAlignment::Right);
        disc_value.setFrame(top_rect(PAUSE_CARD_HEIGHT, 130.0, 322.0, 170.0, 16.0));
        pause_card.addSubview(&disc_value);
        self.row_action_button(
            &pause_card,
            s.disc_drive,
            sel!(playerDisc:),
            top_rect(PAUSE_CARD_HEIGHT, 20.0, 314.0, 280.0, 32.0),
            false,
        );

        // Action row 2: Send text
        self.row_action_button(
            &pause_card,
            s.send_text_row,
            sel!(playerOpenTextBar:),
            top_rect(PAUSE_CARD_HEIGHT, 20.0, 346.0, 280.0, 32.0),
            false,
        );

        // Action row 3: Reveal in Finder
        self.row_action_button(
            &pause_card,
            s.reveal_in_finder,
            sel!(playerRevealFinder:),
            top_rect(PAUSE_CARD_HEIGHT, 20.0, 378.0, 280.0, 32.0),
            false,
        );

        add_separator(&pause_card, 416.0, PAUSE_CARD_HEIGHT, CARD_WIDTH);

        // Footer: Quit Game
        self.row_action_button(
            &pause_card,
            s.quit_game,
            sel!(playerOpenQuitConfirm:),
            top_rect(PAUSE_CARD_HEIGHT, 20.0, 424.0, 280.0, 32.0),
            true,
        );

        // 4b. Centered Confirm Quit Card
        let confirm_frame = rect(
            (bounds.size.width - CARD_WIDTH) * 0.5,
            (bounds.size.height - CONFIRM_CARD_HEIGHT) * 0.5,
            CARD_WIDTH,
            CONFIRM_CARD_HEIGHT,
        );
        let confirm_card = card_surface(&scrim, confirm_frame, 16.0);
        confirm_card.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewMinXMargin
                | NSAutoresizingMaskOptions::ViewMaxXMargin
                | NSAutoresizingMaskOptions::ViewMinYMargin
                | NSAutoresizingMaskOptions::ViewMaxYMargin,
        );
        confirm_card.setHidden(true);

        let confirm_title = make_label(
            mtm,
            s.quit_confirm_title,
            16.0,
            unsafe { NSFontWeightSemibold },
            &NSColor::labelColor(),
            false,
        );
        confirm_title.setFrame(top_rect(CONFIRM_CARD_HEIGHT, 20.0, 22.0, 280.0, 22.0));
        confirm_card.addSubview(&confirm_title);

        let confirm_body = make_label(
            mtm,
            s.quit_confirm_body,
            13.0,
            unsafe { NSFontWeightRegular },
            &NSColor::secondaryLabelColor(),
            false,
        );
        confirm_body.setFrame(top_rect(CONFIRM_CARD_HEIGHT, 20.0, 48.0, 280.0, 20.0));
        confirm_card.addSubview(&confirm_body);

        self.button(
            &confirm_card,
            s.cancel,
            sel!(playerBackToPause:),
            top_rect(CONFIRM_CARD_HEIGHT, 20.0, 96.0, 134.0, 32.0),
        );
        let confirm_quit_btn = self.button(
            &confirm_card,
            s.quit,
            sel!(playerConfirmQuit:),
            top_rect(CONFIRM_CARD_HEIGHT, 166.0, 96.0, 134.0, 32.0),
        );
        confirm_quit_btn.setBezelColor(Some(&NSColor::systemRedColor()));

        Hud {
            titlebar_accessory,
            perf_hud,
            scrim,
            pause_card,
            confirm_card,
            session_label,
            filter,
            mute,
            slider,
            fps_switch,
            disc_value,
            text_bar,
            text_input,
            quitting_bar,
            quitting_label,
            quitting_secondary,
            fps_menu_item,
            perf_detail_menu_item,
        }
    }

    fn install_menus(
        &self,
        main: &NSMenu,
        initial: Playback,
    ) -> (Option<Retained<NSMenuItem>>, Option<Retained<NSMenuItem>>) {
        let mtm = self.mtm();
        let s = self.ivars().strings;
        let cmd = NSEventModifierFlags::Command;

        let app = submenu(main, "Hitode Player", mtm);
        self.item(
            &app,
            s.menu_pause_resume,
            ".",
            cmd,
            sel!(playerTogglePause:),
        );
        app.addItem(&NSMenuItem::separatorItem(mtm));
        self.item(&app, s.quit_game, "q", cmd, sel!(playerQuit:));
        self.item(
            &app,
            s.force_quit,
            "q",
            cmd | NSEventModifierFlags::Option,
            sel!(playerForceQuit:),
        );

        let game = submenu(main, s.menu_game, mtm);
        self.item(&game, s.menu_mute_toggle, "m", cmd, sel!(playerMute:));
        self.item(&game, s.send_text_row, "t", cmd, sel!(playerOpenTextBar:));
        self.item(&game, s.swap_disc, "o", cmd, sel!(playerDisc:));

        let display = submenu(main, s.menu_display, mtm);
        let fps_item = self.item(
            &display,
            s.show_fps,
            "f",
            cmd | NSEventModifierFlags::Shift,
            sel!(playerToggleFpsMenu:),
        );
        fps_item.setState(if initial.show_fps {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        let perf_detail_item = self.item(
            &display,
            s.menu_perf_detail,
            "f",
            cmd | NSEventModifierFlags::Option,
            sel!(playerTogglePerfDetail:),
        );
        display.addItem(&NSMenuItem::separatorItem(mtm));
        for (index, &(name, value)) in UPSCALERS.iter().enumerate() {
            let label = if value == Upscaler::Off { s.off } else { name };
            let item = self.item(
                &display,
                label,
                &(index + 1).to_string(),
                cmd,
                sel!(playerFilterShortcut:),
            );
            item.setTag(index as isize);
        }

        let window = submenu(main, s.menu_window, mtm);
        // Standard responder-chain action on the key window.
        let fullscreen = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(s.menu_fullscreen),
                Some(sel!(toggleFullScreen:)),
                &NSString::from_str("f"),
            )
        };
        fullscreen.setKeyEquivalentModifierMask(cmd | NSEventModifierFlags::Control);
        window.addItem(&fullscreen);

        (Some(fps_item), Some(perf_detail_item))
    }

    fn item(
        &self,
        menu: &NSMenu,
        title: &str,
        key: &str,
        flags: NSEventModifierFlags,
        action: Sel,
    ) -> Retained<NSMenuItem> {
        let item = unsafe {
            let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(self.mtm()),
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(key),
            );
            item.setTarget(Some(self));
            item
        };
        item.setKeyEquivalentModifierMask(flags);
        menu.addItem(&item);
        item
    }
}

fn submenu(main: &NSMenu, title: &str, mtm: MainThreadMarker) -> Retained<NSMenu> {
    let title = NSString::from_str(title);
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &title);
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &title,
            None,
            &NSString::from_str(""),
        )
    };
    item.setSubmenu(Some(&menu));
    main.addItem(&item);
    menu
}

#[cfg(test)]
mod tests {
    use super::compute_frame_stats;

    #[test]
    fn frame_stats_uses_fallback_when_empty() {
        let stats = compute_frame_stats(&[], 59.8);
        assert!((stats.fps - 59.8).abs() < 1e-6);
        assert_eq!(stats.avg_ms, None);
        assert_eq!(stats.p99_ms, None);
    }

    #[test]
    fn frame_stats_computes_avg_fps_and_p99() {
        let mut samples = vec![16.0_f32; 99];
        samples.push(32.0);
        let stats = compute_frame_stats(&samples, 0.0);
        assert!((stats.avg_ms.unwrap() - 16.16).abs() < 0.01);
        assert!((stats.p99_ms.unwrap() - 32.0).abs() < 0.01);
        assert!((stats.fps - (1000.0 / 16.16)).abs() < 0.1);
    }
}
