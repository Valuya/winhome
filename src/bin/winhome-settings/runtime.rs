//! The winhome library talks D-Bus through zbus on tokio. GTK owns the main
//! thread, so library calls run on a small tokio runtime of their own and the
//! GTK side awaits their results without ever blocking.

use std::future::Future;
use std::sync::OnceLock;
use tokio::runtime::Runtime;

const WORKER_THREADS: usize = 2;
const THREAD_NAME: &str = "winhome-dbus";

fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(WORKER_THREADS)
            .thread_name(THREAD_NAME)
            .enable_all()
            .build()
            .expect("starting the tokio runtime")
    })
}

/// Run `future` on the tokio runtime; await the result from the GTK side.
pub async fn run<F>(future: F) -> F::Output
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    match runtime().spawn(future).await {
        Ok(output) => output,
        Err(error) => std::panic::resume_unwind(error.into_panic()),
    }
}

/// Run blocking work (spawning `gsettings`, `systemctl`) off the GTK thread.
pub async fn run_blocking<F, T>(function: F) -> T
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    match runtime().spawn_blocking(function).await {
        Ok(output) => output,
        Err(error) => std::panic::resume_unwind(error.into_panic()),
    }
}

/// Fire and forget, for long-lived listeners.
pub fn spawn<F>(future: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    runtime().spawn(future);
}
