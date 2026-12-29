//! The command-line driver: runs a program's JavaScript and event loop with no window, no GPU
//! and no layout, and ends when nothing more can happen.
//!
//! The process status is 1 if the program could not start or an error went uncaught, and
//! otherwise whatever `rendrix.exit` or `rendrix.exitCode` chose.

use crate::bundle::AppBundle;
use crate::session::Session;
use std::time::Duration;

/// Shortest and longest pause while waiting for something outside the program (I/O, a worker,
/// input). The pause doubles from one to the other while nothing happens.
const MIN_WAIT: Duration = Duration::from_micros(200);
const MAX_WAIT: Duration = Duration::from_millis(10);

pub fn run(bundle: &AppBundle) -> Result<(), String> {
    let mut session = Session::new_script(bundle)?;
    let mut wait = MIN_WAIT;
    loop {
        let tick = session.js.tick();
        if tick.wants_frame {
            let now = session.js.now_ms();
            session.js.run_animation_frame(now);
        }
        session.js.present_gpu();
        let delivered = !session.js.poll_workers().is_empty();
        let quit = session.js.take_window_commands().iter().any(|c| matches!(c, rendrix_js::WindowCommand::Quit | rendrix_js::WindowCommand::Close));

        // Errors were already printed where they happened.
        if session.js.take_uncaught() > 0 || !session.js.take_errors().is_empty() {
            std::process::exit(1);
        }
        if quit || !session.js.keeps_alive() {
            return Ok(());
        }
        if delivered {
            wait = MIN_WAIT;
            continue;
        }

        let tick = session.js.tick_info();
        let now = session.js.now_ms();
        let until_timer = tick.next_timer_ms.map(|t| Duration::from_secs_f64((t - now).max(0.0) / 1000.0));
        let pause = if tick.wants_frame {
            Duration::from_millis(16)
        } else if tick.pending_io || session.js.worker_alive() {
            let pause = until_timer.map_or(wait, |t| t.min(wait));
            wait = (wait * 2).min(MAX_WAIT);
            pause
        } else {
            wait = MIN_WAIT;
            // Capped so that a signal is noticed promptly during a long sleep.
            until_timer.unwrap_or(MAX_WAIT).min(Duration::from_millis(50))
        };
        if !pause.is_zero() {
            std::thread::sleep(pause);
        }
    }
}
