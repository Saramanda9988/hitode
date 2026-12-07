#[cfg(target_os = "macos")]
mod cli;
#[cfg(target_os = "macos")]
mod icon;
#[cfg(target_os = "macos")]
mod l10n;
#[cfg(target_os = "macos")]
mod overlay;

#[cfg(target_os = "macos")]
#[global_allocator]
static ALLOCATOR: adv_shell::CountingAllocator = adv_shell::CountingAllocator;

#[cfg(not(target_os = "macos"))]
fn main() -> std::process::ExitCode {
    eprintln!("hitode-player requires macOS.");
    std::process::ExitCode::FAILURE
}

#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    use std::{env, path::PathBuf, process::ExitCode};

    let result = objc2::rc::autoreleasepool(|_| {
        let home = env::var_os("HOME").map(PathBuf::from);
        match cli::parse(env::args_os().skip(1), home.as_deref())? {
            cli::Command::Help => println!("{}", cli::HELP),
            cli::Command::ListFonts => {
                println!("{}", cli::fonts_json(&adv_shell::system_font_families()))
            }
            cli::Command::Play(game) => return mac::play(*game),
        }
        Ok(0)
    });
    match result {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("hitode-player: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use crate::{cli::Game, icon, overlay::Controller};
    use adv_shell::{Execution, Session, window::GameView};
    use block2::RcBlock;
    use objc2::{MainThreadMarker, MainThreadOnly, rc::Retained, runtime::ProtocolObject};
    use objc2_app_kit::*;
    use objc2_foundation::{
        NSNotification, NSNotificationCenter, NSObjectProtocol, NSOperationQueue, NSPoint,
        NSProcessInfo, NSRect, NSSize, NSString,
    };
    use std::{
        cell::RefCell,
        ptr::NonNull,
        rc::{Rc, Weak},
    };

    type Observer = (
        Retained<NSNotificationCenter>,
        Retained<ProtocolObject<dyn NSObjectProtocol>>,
    );
    struct Observers(Vec<Observer>);
    // Foundation owns the observer blocks. Keep the non-Send session on the
    // AppKit thread, including when a center copies or releases a block.
    thread_local! {
        static OBSERVED_SESSION: RefCell<Weak<Session>> = const { RefCell::new(Weak::new()) };
    }

    impl Drop for Observers {
        fn drop(&mut self) {
            for (center, token) in &self.0 {
                unsafe { center.removeObserver((**token).as_ref()) };
            }
            OBSERVED_SESSION.with_borrow_mut(|slot| *slot = Weak::new());
        }
    }

    fn observe(session: &Rc<Session>, window: &NSWindow) -> Observers {
        OBSERVED_SESSION.with_borrow_mut(|slot| *slot = Rc::downgrade(session));
        let app = NSNotificationCenter::defaultCenter();
        let workspace = NSWorkspace::sharedWorkspace().notificationCenter();
        let queue = NSOperationQueue::mainQueue();
        let mut tokens = Vec::new();
        // The centers retain their blocks. Limit window events to the game window so a
        // guest dialog or a disc picker does not suspend the game when it disappears.
        #[derive(Clone, Copy)]
        enum Event {
            Active(bool),
            Minimized(bool),
            Occlusion,
            Sleep(bool),
            PowerOff,
        }
        let game_window: Option<&objc2::runtime::AnyObject> = Some(window);
        for (center, name, object, event) in unsafe {
            [
                (
                    &app,
                    NSApplicationDidBecomeActiveNotification,
                    None,
                    Event::Active(true),
                ),
                (
                    &app,
                    NSApplicationDidResignActiveNotification,
                    None,
                    Event::Active(false),
                ),
                (
                    &app,
                    NSWindowDidMiniaturizeNotification,
                    game_window,
                    Event::Minimized(true),
                ),
                (
                    &app,
                    NSWindowDidDeminiaturizeNotification,
                    game_window,
                    Event::Minimized(false),
                ),
                (
                    &app,
                    NSWindowDidChangeOcclusionStateNotification,
                    game_window,
                    Event::Occlusion,
                ),
                (
                    &workspace,
                    NSWorkspaceWillSleepNotification,
                    None,
                    Event::Sleep(true),
                ),
                (
                    &workspace,
                    NSWorkspaceDidWakeNotification,
                    None,
                    Event::Sleep(false),
                ),
                (
                    &workspace,
                    NSWorkspaceWillPowerOffNotification,
                    None,
                    Event::PowerOff,
                ),
            ]
        } {
            let block = RcBlock::new(move |note: NonNull<NSNotification>| {
                let Some(session) = OBSERVED_SESSION.with_borrow(Weak::upgrade) else {
                    return;
                };
                match event {
                    Event::Active(active) => session.set_active(active),
                    Event::Minimized(minimized) => session.set_minimized(minimized),
                    Event::Sleep(sleeping) => session.sleep(sleeping),
                    Event::PowerOff => session.power_off(),
                    Event::Occlusion => {
                        // AppKit supplies this notification on the main queue and the
                        // registration filters its object to the player's window.
                        if let Some(object) = unsafe { note.as_ref().object() }
                            && let Some(window) = object.downcast_ref::<NSWindow>()
                        {
                            session.set_occluded(
                                !window
                                    .occlusionState()
                                    .contains(NSWindowOcclusionState::Visible),
                            );
                        }
                    }
                }
            });
            let token = unsafe {
                center.addObserverForName_object_queue_usingBlock(
                    Some(name),
                    object,
                    Some(&queue),
                    &block,
                )
            };
            tokens.push((Retained::clone(center), token));
        }
        Observers(tokens)
    }

    pub fn play(game: Game) -> Result<u8, String> {
        let mtm = MainThreadMarker::new().ok_or("AppKit requires the main thread")?;
        NSProcessInfo::processInfo().setProcessName(&NSString::from_str("Hitode Player"));
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        app.finishLaunching();
        if let Some(dock_icon) = icon::load_dock_icon(&game.exe, game.icon.as_deref()) {
            // SAFETY: AppKit receives a non-null, validated image on the main thread.
            unsafe { app.setApplicationIconImage(Some(&dock_icon)) };
        }

        let frame = NSRect::new(
            NSPoint::new(0., 0.),
            NSSize::new(game.width.into(), game.height.into()),
        );
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                frame,
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::Miniaturizable
                    | NSWindowStyleMask::Resizable,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&NSString::from_str(&game.title));
        window.setBackgroundColor(Some(&NSColor::blackColor()));
        window.setAcceptsMouseMovedEvents(true);
        window.setCollectionBehavior(NSWindowCollectionBehavior::FullScreenPrimary);
        window.center();

        let content = window.contentView().ok_or("missing window content view")?;
        let view = GameView::new(game.width, game.height)?;
        view.setFrame(content.bounds());
        view.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        content.addSubview(&view);
        window.makeFirstResponder(Some(&view));

        // Session attaches guest menus to this exact NSMenu instance.
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(""));
        app.setMainMenu(Some(&menu));
        let initial_disc = game
            .options
            .cdroms
            .iter()
            .find(|(letter, _)| *letter == 'D')
            .map(|(_, path)| path.clone());
        let title = game.title;
        let exe = game.exe;
        let lang = game.lang;
        let playback = game.playback;
        let execution = Execution::new(game.wine)?;
        let result = Rc::new(RefCell::new(None));
        let output = result.clone();
        let session = Rc::new(Session::new_with_execution(
            view.clone(),
            game.options,
            Box::new(move |finished| {
                *output.borrow_mut() = Some(finished.map(|f| f.exit_code).map_err(|e| e.message));
                let app = NSApplication::sharedApplication(mtm);
                app.stop(None);
                // stop: takes effect at an event boundary, including when invoked by
                // adv-shell's CFRunLoop source while AppKit is waiting for input.
                if let Some(event) = NSEvent::otherEventWithType_location_modifierFlags_timestamp_windowNumber_context_subtype_data1_data2(
                    NSEventType::ApplicationDefined, NSPoint::new(0., 0.), NSEventModifierFlags::empty(),
                    0., 0, None, 0, 0, 0,
                ) {
                    app.postEvent_atStart(&event, false);
                }
            }),
            &execution,
        )?);
        session.set_upscaler(playback.upscaler);
        session.set_scaling(playback.scaling);
        session.set_volume(playback.volume);
        session.set_fast_forward_toggle(playback.toggle);

        let controller = Controller::install(
            &window,
            &content,
            view,
            &menu,
            session.clone(),
            playback,
            &title,
            exe,
            initial_disc,
            lang.as_deref(),
        );
        window.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
        app.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
        let observers = observe(&session, &window);
        window.makeKeyAndOrderFront(None);
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
        session.set_active(app.isActive());
        session.set_minimized(window.isMiniaturized());
        session.set_occluded(
            !window
                .occlusionState()
                .contains(NSWindowOcclusionState::Visible),
        );
        if result.borrow().is_none() {
            app.run();
        }
        controller.shutdown();
        drop(observers);
        app.setDelegate(None);
        window.setDelegate(None);
        app.setMainMenu(None);
        result
            .borrow_mut()
            .take()
            .ok_or("application stopped before the game finished")?
    }
}
