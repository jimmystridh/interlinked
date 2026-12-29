use std::time::Duration;

use crate::state::App;

#[derive(Default)]
pub struct Menu {
    last: Option<Status>,
    quitting: bool,
}

#[derive(Default, PartialEq, Eq)]
struct Status {
    enabled: bool,
    busy: bool,
    paused: bool,
    running: usize,
    approvals: usize,
    phones: usize,
}

impl Status {
    fn read(app: &App, paused: bool) -> Self {
        let mut status = Self {
            enabled: app.service.background,
            busy: app.service.configuring,
            paused,
            phones: app.remote.phones.as_ref().map_or(0, |phones| {
                phones.list().iter().filter(|(_, online)| *online).count()
            }),
            ..Default::default()
        };
        for composer in app.composers.values() {
            status.running += usize::from(composer.running());
            status.approvals += composer.approvals.len();
        }
        status
    }

    fn idle(&self) -> bool {
        !self.busy && self.running == 0 && self.approvals == 0
    }

    fn publish(self, app: &mut App, agent: bool) {
        if app.service.menu.last.as_ref() == Some(&self) {
            return;
        }
        #[cfg(target_os = "macos")]
        unsafe {
            interlinked_menu(
                agent,
                self.enabled,
                self.busy,
                self.paused,
                self.running,
                self.approvals,
                self.phones,
            );
        }
        app.service.menu.last = Some(self);
    }
}

pub fn action(app: &mut App, command: u64) {
    match command {
        2 => app.toggle_background(),
        3 if Status::read(app, false).idle() => {
            app.service.menu.quitting = true;
            if app.service.background {
                app.toggle_background();
            }
        }
        _ => {}
    }
}

pub fn poll(app: &mut App, tx: &mut rune::Tx) {
    if app.demo.is_some()
        || crate::is_headless_tooling()
        || cfg!(test)
        || !cfg!(target_os = "macos")
    {
        return;
    }
    let status = Status::read(app, false);
    if app.service.menu.quitting && !status.busy {
        app.service.menu.quitting = false;
        if !status.enabled && status.idle() {
            tx.quit();
            return;
        }
    }
    status.publish(app, false);
    tx.wake_after(Duration::from_secs(1));
}

#[cfg(target_os = "macos")]
extern "C" {
    fn interlinked_menu(
        agent: bool,
        enabled: bool,
        busy: bool,
        paused: bool,
        running: usize,
        approvals: usize,
        phones: usize,
    );
    fn interlinked_agent_loop(
        context: *mut std::ffi::c_void,
        tick: extern "C" fn(*mut std::ffi::c_void, isize) -> bool,
    );
}

pub fn agent(
    app: &mut App,
    mut desktop_active: impl FnMut() -> anyhow::Result<bool>,
) -> anyhow::Result<bool> {
    let start = std::time::Instant::now();
    let mut paused = false;
    let mut quit = false;
    let mut step = |command: isize| -> anyhow::Result<bool> {
        if desktop_active()? {
            return Ok(false);
        }
        if !paused {
            app.drain();
        }
        if command != 0 && Status::read(app, paused).idle() {
            match command {
                2 => {
                    paused = !paused;
                    if paused {
                        app.remote = Default::default();
                    } else {
                        app.start_remote();
                    }
                }
                3 => {
                    quit = true;
                    return Ok(false);
                }
                _ => {}
            }
        }
        if !paused {
            let clock = start.elapsed().as_secs_f64();
            app.tick(clock);
            app.poll_blocker(clock);
        }
        Status::read(app, paused).publish(app, true);
        Ok(true)
    };
    #[cfg(target_os = "macos")]
    {
        type Tick<'a> = &'a mut dyn FnMut(isize) -> bool;
        extern "C" fn tick(context: *mut std::ffi::c_void, command: isize) -> bool {
            // AppKit runs this callback synchronously on the calling thread until the timer is invalidated.
            unsafe { (*context.cast::<Tick<'_>>())(command) }
        }
        let mut error = None;
        let mut callback: Tick<'_> = &mut |command| {
            step(command).unwrap_or_else(|e| {
                error = Some(e);
                false
            })
        };
        unsafe { interlinked_agent_loop(std::ptr::from_mut(&mut callback).cast(), tick) };
        if let Some(e) = error {
            return Err(e);
        }
    }
    #[cfg(not(target_os = "macos"))]
    while step(0)? {
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(quit)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_online_phones_count_and_busy_sessions_block_quit() {
        let mut app = crate::demo_app(false);
        app.remote.phones = Some(crate::remote::Phones::scene(&[
            ("Phone", Default::default(), true, 0),
            ("Offline", Default::default(), false, 0),
        ]));
        assert_eq!(Status::read(&app, false).phones, 1);
        crate::scenes::open(&mut app, "Fix flaky webhook");
        let key = app.selected.clone().unwrap();
        app.insert_text(&key, "Demo turn");
        app.send_prompt(&key);
        assert_eq!(Status::read(&app, false).running, 1);
        action(&mut app, 3);
        assert!(!app.service.menu.quitting);
    }
}
