//! The game and the two HUD surfaces are sibling views. AppKit hit-tests only
//! the visible surface, leaving the rest of the Metal view available for input.
use crate::cli::{Playback, SCALINGS, UPSCALERS};
use adv_shell::{Session, window::GameView};
use block2::RcBlock;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Sel},
    sel,
};
use objc2_app_kit::*;
use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};
use std::{
    cell::{Cell, OnceCell},
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

struct Hud {
    pill: Retained<NSVisualEffectView>,
    toolbar: Retained<NSVisualEffectView>,
    pause: Retained<NSButton>,
    mute: Retained<NSButton>,
    slider: Retained<NSSlider>,
    filter: Retained<NSPopUpButton>,
}

pub(crate) struct State {
    view: Retained<GameView>,
    session: Rc<Session>,
    hud: OnceCell<Hud>,
    paused: Cell<bool>,
    last_audible: Cell<u8>,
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

        #[unsafe(method(windowDidResignKey:))]
        fn resigned(&self, _sender: &objc2_foundation::NSNotification) {
            self.ivars().session.resign_key();
        }
    }
    unsafe impl NSApplicationDelegate for Controller {
        #[unsafe(method(applicationShouldTerminate:))]
        fn should_terminate(&self, _sender: &NSApplication) -> NSApplicationTerminateReply {
            self.close_game();
            // Keep accepting close gestures. The completion callback ends app.run().
            NSApplicationTerminateReply::TerminateCancel
        }
    }
    impl Controller {
        #[unsafe(method(playerQuit:))]
        fn quit(&self, _sender: &AnyObject) { self.close_game(); }

        #[unsafe(method(playerForceQuit:))]
        fn force_quit(&self, _sender: &AnyObject) { self.ivars().session.force_close(); }

        #[unsafe(method(playerHud:))]
        fn toggle_hud(&self, _sender: &AnyObject) {
            let hud = self.hud();
            let expand = hud.toolbar.isHidden();
            if expand && let Some(window) = self.ivars().view.window() {
                let size = self.ivars().view.bounds().size;
                let panel = hud.toolbar.frame().size;
                if size.width < panel.width + 16. || size.height < panel.height + 16. {
                    window.setContentSize(NSSize::new(
                        size.width.max(panel.width + 16.), size.height.max(panel.height + 16.),
                    ));
                }
            }
            hud.pill.setHidden(expand);
            hud.toolbar.setHidden(!expand);
            self.focus_game();
        }

        #[unsafe(method(playerPause:))]
        fn toggle_pause(&self, _sender: &AnyObject) {
            let paused = !self.ivars().paused.get();
            self.ivars().paused.set(paused);
            self.ivars().session.set_paused(paused);
            self.hud().pause.setTitle(&NSString::from_str(if paused { "▶" } else { "⏸" }));
            self.hud().pause.setToolTip(Some(&NSString::from_str(if paused { "Resume" } else { "Pause" })));
            self.focus_game();
        }

        #[unsafe(method(playerFastForward:))]
        fn fast_forward(&self, sender: &NSButton) {
            self.ivars().session.set_fast_forward_toggle(sender.state() == NSControlStateValueOn);
            self.focus_game();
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
        fn scaling(&self, sender: &NSPopUpButton) {
            if let Some(&(_, mode)) = SCALINGS.get(sender.indexOfSelectedItem() as usize) {
                self.ivars().session.set_scaling(mode);
            }
            self.focus_game();
        }

        #[unsafe(method(playerMute:))]
        fn toggle_mute(&self, _sender: &AnyObject) {
            let volume = if self.hud().slider.integerValue() == 0 {
                self.ivars().last_audible.get()
            } else {
                0
            };
            self.volume(volume);
            self.focus_game();
        }

        #[unsafe(method(playerVolume:))]
        fn move_slider(&self, sender: &NSSlider) {
            self.volume(sender.integerValue().clamp(0, 100) as u8);
        }

        #[unsafe(method(playerDisc:))]
        fn open_disc(&self, _sender: &AnyObject) {
            let Some(window) = self.ivars().view.window() else { return };
            if window.attachedSheet().is_some() { return; }
            let panel = NSOpenPanel::openPanel(self.mtm());
            panel.setTitle(Some(&NSString::from_str("Mount disc in drive D:")));
            panel.setCanChooseFiles(true);
            panel.setCanChooseDirectories(false);
            panel.setAllowsMultipleSelection(false);
            let selected = panel.clone();
            let session = Rc::downgrade(&self.ivars().session);
            let complete = RcBlock::new(move |response: isize| {
                if response == NSModalResponseOK
                    && let Some(session) = session.upgrade()
                    && let Some(path) = selected.URL().and_then(|url| url.path())
                {
                    let reply = session.change_disc('D', PathBuf::from(path.to_string()));
                    // The execution thread needs the UI run loop to deliver the change.
                    std::thread::spawn(move || match reply.recv_timeout(Duration::from_secs(10)) {
                        Ok(Ok(())) => {}
                        Ok(Err(e)) => eprintln!("hitode-player: disc change failed: {e}"),
                        Err(e) => eprintln!("hitode-player: no disc change confirmation: {e}"),
                    });
                }
            });
            // NSOpenPanel copies the completion block for the lifetime of the sheet.
            unsafe {
                let _: () = msg_send![&*panel, beginSheetModalForWindow: &*window, completionHandler: &*complete];
            }
        }
    }
);

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

fn surface(parent: &NSView, w: f64, h: f64) -> Retained<NSVisualEffectView> {
    let size = parent.bounds().size;
    let view = NSVisualEffectView::initWithFrame(
        NSVisualEffectView::alloc(parent.mtm()),
        rect(size.width - w - 8., size.height - h - 8., w, h),
    );
    view.setMaterial(NSVisualEffectMaterial::Menu);
    view.setBlendingMode(NSVisualEffectBlendingMode::WithinWindow);
    view.setState(NSVisualEffectState::Active);
    view.setWantsLayer(true);
    if let Some(layer) = view.layer() {
        layer.setCornerRadius(12.);
        layer.setMasksToBounds(true);
    }
    view.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewMinXMargin | NSAutoresizingMaskOptions::ViewMinYMargin,
    );
    parent.addSubview(&view);
    view
}

impl Controller {
    pub fn install(
        parent: &NSView,
        view: Retained<GameView>,
        menu: &NSMenu,
        session: Rc<Session>,
        playback: Playback,
    ) -> Retained<Self> {
        let allocated = Self::alloc(parent.mtm()).set_ivars(State {
            view,
            session,
            hud: OnceCell::new(),
            paused: Cell::new(false),
            last_audible: Cell::new(if playback.volume == 0 {
                100
            } else {
                playback.volume
            }),
            asked: Cell::new(None),
        });
        let target: Retained<Self> = unsafe { msg_send![super(allocated), init] };
        let hud = target.build_hud(parent, playback);
        assert!(target.ivars().hud.set(hud).is_ok());
        target.install_menus(menu);
        target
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

    fn close_game(&self) {
        // Match adv-launcher's close.rs: ignore accidental double clicks and let a
        // later close ask again after the guest's own prompt has been dismissed.
        let now = Instant::now();
        if let Some(asked) = self.ivars().asked.get() {
            let elapsed = now.duration_since(asked);
            if elapsed < Duration::from_secs_f64(NSEvent::doubleClickInterval().min(1.)) {
                return;
            }
            if elapsed <= Duration::from_secs(3) {
                self.ivars().session.force_close();
                return;
            }
        }
        self.ivars().asked.set(Some(now));
        self.ivars().session.request_close();
    }

    fn select_filter(&self, index: isize) {
        if let Some(&(_, filter)) = UPSCALERS.get(index as usize) {
            self.hud().filter.selectItemAtIndex(index);
            self.ivars().session.set_upscaler(filter);
        }
        self.focus_game();
    }

    fn volume(&self, volume: u8) {
        if volume > 0 {
            self.ivars().last_audible.set(volume);
        }
        self.ivars().session.set_volume(volume);
        self.hud().slider.setIntegerValue(volume.into());
        self.hud()
            .mute
            .setTitle(&NSString::from_str(if volume == 0 {
                "Unmute"
            } else {
                "Mute"
            }));
    }

    fn button(
        &self,
        parent: &NSView,
        title: &str,
        tip: &str,
        action: Sel,
        frame: NSRect,
    ) -> Retained<NSButton> {
        // Every action passed here is implemented by this retained controller.
        let button = unsafe {
            NSButton::buttonWithTitle_target_action(
                &NSString::from_str(title),
                Some(self),
                Some(action),
                self.mtm(),
            )
        };
        button.setFrame(frame);
        button.setToolTip(Some(&NSString::from_str(tip)));
        parent.addSubview(&button);
        button
    }

    fn popup<T: PartialEq>(
        &self,
        parent: &NSView,
        choices: &[(&str, T)],
        selected: T,
        action: Sel,
        frame: NSRect,
    ) -> Retained<NSPopUpButton> {
        let popup = unsafe {
            let popup = NSPopUpButton::initWithFrame_pullsDown(
                NSPopUpButton::alloc(self.mtm()),
                frame,
                false,
            );
            popup.setTarget(Some(self));
            popup.setAction(Some(action));
            popup
        };
        for (index, (name, value)) in choices.iter().enumerate() {
            popup.addItemWithTitle(&NSString::from_str(name));
            if value == &selected {
                popup.selectItemAtIndex(index as isize);
            }
        }
        parent.addSubview(&popup);
        popup
    }

    fn build_hud(&self, parent: &NSView, initial: Playback) -> Hud {
        let pill = surface(parent, 44., 24.);
        let show = self.button(
            &pill,
            "HUD",
            "Show player controls",
            sel!(playerHud:),
            rect(0., 0., 44., 24.),
        );
        show.setBordered(false);
        let toolbar = surface(parent, 270., 100.);
        toolbar.setHidden(true);
        let pause = self.button(
            &toolbar,
            "⏸",
            "Pause",
            sel!(playerPause:),
            rect(6., 64., 42., 30.),
        );
        let fast = self.button(
            &toolbar,
            "⏩",
            "Toggle fast-forward key mode",
            sel!(playerFastForward:),
            rect(48., 64., 46., 30.),
        );
        fast.setButtonType(NSButtonType::PushOnPushOff);
        fast.setState(if initial.toggle {
            NSControlStateValueOn
        } else {
            NSControlStateValueOff
        });
        self.button(
            &toolbar,
            "Swap Disc D:",
            "Mount a disc image",
            sel!(playerDisc:),
            rect(97., 64., 122., 30.),
        );
        self.button(
            &toolbar,
            "×",
            "Hide player controls",
            sel!(playerHud:),
            rect(230., 64., 34., 30.),
        );
        let filter = self.popup(
            &toolbar,
            &UPSCALERS,
            initial.upscaler,
            sel!(playerFilter:),
            rect(8., 36., 130., 26.),
        );
        let scale = self.popup(
            &toolbar,
            &SCALINGS,
            initial.scaling,
            sel!(playerScaling:),
            rect(142., 36., 120., 26.),
        );
        filter.setToolTip(Some(&NSString::from_str("Upscaler")));
        scale.setToolTip(Some(&NSString::from_str("Scaling")));
        let mute = self.button(
            &toolbar,
            if initial.volume == 0 {
                "Unmute"
            } else {
                "Mute"
            },
            "Toggle mute",
            sel!(playerMute:),
            rect(6., 5., 82., 28.),
        );
        let slider = unsafe {
            NSSlider::sliderWithTarget_action(Some(self), Some(sel!(playerVolume:)), self.mtm())
        };
        slider.setFrame(rect(94., 9., 164., 20.));
        slider.setMinValue(0.);
        slider.setMaxValue(100.);
        slider.setIntegerValue(initial.volume.into());
        slider.setContinuous(true);
        slider.setToolTip(Some(&NSString::from_str("Volume")));
        toolbar.addSubview(&slider);
        Hud {
            pill,
            toolbar,
            pause,
            mute,
            slider,
            filter,
        }
    }

    fn install_menus(&self, main: &NSMenu) {
        let mtm = self.mtm();
        let cmd = NSEventModifierFlags::Command;
        let app = submenu(main, "Hitode Player", mtm);
        self.item(&app, "Quit Hitode Player", "q", cmd, sel!(playerQuit:));
        self.item(
            &app,
            "Force Quit Game",
            "q",
            cmd | NSEventModifierFlags::Option,
            sel!(playerForceQuit:),
        );
        let game = submenu(main, "Game", mtm);
        self.item(&game, "Pause / Resume", "p", cmd, sel!(playerPause:));
        self.item(&game, "Mute / Unmute", "m", cmd, sel!(playerMute:));
        self.item(&game, "Mount Disc D:…", "o", cmd, sel!(playerDisc:));
        let display = submenu(main, "Display", mtm);
        self.item(
            &display,
            "Toggle Floating HUD",
            "h",
            cmd | NSEventModifierFlags::Shift,
            sel!(playerHud:),
        );
        display.addItem(&NSMenuItem::separatorItem(mtm));
        for (index, (name, _)) in UPSCALERS.iter().enumerate() {
            let item = self.item(
                &display,
                name,
                &(index + 1).to_string(),
                cmd,
                sel!(playerFilterShortcut:),
            );
            item.setTag(index as isize);
        }
        let window = submenu(main, "Window", mtm);
        // Standard responder-chain action on the key window.
        let fullscreen = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str("Toggle Full Screen"),
                Some(sel!(toggleFullScreen:)),
                &NSString::from_str("f"),
            )
        };
        fullscreen.setKeyEquivalentModifierMask(cmd | NSEventModifierFlags::Control);
        window.addItem(&fullscreen);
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
