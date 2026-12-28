//! Views that read a pane's clone again whenever it changes: however often
//! they ask, one read runs for each pane, and one more after it.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use tokio::sync::{Mutex as AsyncMutex, OnceCell};

use crate::error::ApiError;

type Answer<T> = Arc<OnceCell<Result<T, ApiError>>>;

/// By pane, and what of it is read.
type Next<T> = HashMap<(u32, String), Answer<T>>;

/// One kind of read. Those who ask while one runs share the next one, which
/// sees what changed since.
#[derive(Debug)]
pub struct Looks<T> {
    next: LazyLock<Mutex<Next<T>>>,
}

/// All kinds take turns on a pane.
static TURNS: LazyLock<Mutex<HashMap<u32, Arc<AsyncMutex<()>>>>> = LazyLock::new(Default::default);

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl<T: Clone + Send + Sync + 'static> Looks<T> {
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Self {
        Self {
            next: LazyLock::new(Default::default),
        }
    }

    /// `read` for `what` of pane `id`, off the async threads.
    pub async fn look(
        &self,
        id: u32,
        what: &str,
        read: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
    ) -> Result<T, ApiError> {
        let key = (id, what.to_string());
        let answer = locked(&self.next).entry(key.clone()).or_default().clone();
        let run = || async {
            let turn = locked(&TURNS).entry(id).or_default().clone();
            let _turn = turn.lock().await;
            // From here on a change may be missed: who asks now gets the next.
            locked(&self.next).remove(&key);
            tauri::async_runtime::spawn_blocking(read)
                .await
                .unwrap_or_else(|e| Err(ApiError::internal(format!("task failed: {e}"))))
        };
        answer.get_or_init(run).await.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    /// A burst of changes on a slow clone: two reads, never at once, and who
    /// asked after a change gets an answer from after it.
    #[tokio::test]
    async fn a_burst_is_one_read_and_one_more() {
        static KIND: Looks<u32> = Looks::new();
        static OTHER: Looks<u32> = Looks::new();
        static READS: AtomicU32 = AtomicU32::new(0);
        static NOW: AtomicU32 = AtomicU32::new(0);
        let read = || {
            assert_eq!(NOW.fetch_add(1, Ordering::SeqCst), 0, "two at once");
            std::thread::sleep(Duration::from_millis(150));
            NOW.fetch_sub(1, Ordering::SeqCst);
            Ok(READS.fetch_add(1, Ordering::SeqCst) + 1)
        };
        let first = tokio::spawn(KIND.look(1, "", read));
        while NOW.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let more: Vec<_> = (0..50)
            .map(|_| tokio::spawn(KIND.look(1, "", read)))
            .collect();
        let other = tokio::spawn(OTHER.look(1, "", read));
        assert_eq!(first.await.unwrap(), Ok(1));
        let mut later = Vec::new();
        for m in more {
            later.push(m.await.unwrap().unwrap());
        }
        assert!(later.iter().all(|n| *n > 1 && *n == later[0]), "{later:?}");
        other.await.unwrap().unwrap();
        assert_eq!(READS.load(Ordering::SeqCst), 3);
    }
}
