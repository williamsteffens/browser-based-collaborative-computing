//! Optional bounded cache of downloaded WASM modules, keyed by content hash.
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

/// Modules are content-addressed, so cached bytes never need invalidation.
/// A capacity of zero disables caching: every lookup downloads again.
pub struct ModuleCache {
    capacity: usize,
    entries: HashMap<String, Arc<[u8]>>,
    order: VecDeque<String>,
}

impl ModuleCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            entries: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub async fn get_or_fetch<E, F>(
        &mut self,
        hash: &str,
        fetch: F,
    ) -> Result<Arc<[u8]>, E>
    where
        F: AsyncFnOnce() -> Result<Vec<u8>, E>,
    {
        if let Some(bytes) = self.entries.get(hash) {
            return Ok(bytes.clone());
        }
        let bytes: Arc<[u8]> = fetch().await?.into();
        if self.capacity > 0 {
            // Bound memory for long-running providers; evict the oldest.
            if self.order.len() >= self.capacity
                && let Some(oldest) = self.order.pop_front()
            {
                self.entries.remove(&oldest);
            }
            self.order.push_back(hash.to_owned());
            self.entries.insert(hash.to_owned(), bytes.clone());
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    async fn get(cache: &mut ModuleCache, hash: &str, fetches: &Cell<u32>) {
        cache
            .get_or_fetch(hash, async || {
                fetches.set(fetches.get() + 1);
                Ok::<_, ()>(hash.as_bytes().to_vec())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn reuses_cached_modules_and_evicts_the_oldest() {
        let fetches = Cell::new(0);
        let mut cache = ModuleCache::new(2);
        get(&mut cache, "a", &fetches).await;
        get(&mut cache, "a", &fetches).await;
        assert_eq!(fetches.get(), 1);
        get(&mut cache, "b", &fetches).await;
        get(&mut cache, "c", &fetches).await;
        get(&mut cache, "b", &fetches).await;
        assert_eq!(fetches.get(), 3);
        get(&mut cache, "a", &fetches).await;
        assert_eq!(fetches.get(), 4);
    }

    #[tokio::test]
    async fn zero_capacity_always_downloads() {
        let fetches = Cell::new(0);
        let mut cache = ModuleCache::new(0);
        get(&mut cache, "a", &fetches).await;
        get(&mut cache, "a", &fetches).await;
        assert_eq!(fetches.get(), 2);
    }
}
