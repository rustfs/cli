//! Bounded registration and exclusive ownership until a transfer completes.

use crate::buffer::{self, Buffer};
use http::{HeaderMap, Method};
use rc_core::{Error, RdmaBackend, Result};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex as AsyncMutex, OwnedSemaphorePermit, Semaphore, SemaphorePermit, watch};

const WINDOW_WAIT: Duration = Duration::from_secs(60);
pub(crate) const WINDOW: usize = rc_s3::multipart::DEFAULT_PART_SIZE as usize;
const SMALL_WINDOW: usize = 1024 * 1024;
const WINDOWS_PER_POOL: usize = 2;
const FULL_READ_WINDOWS: usize = 4;
static AGENTS: Semaphore = Semaphore::const_new(8);
#[cfg(test)]
pub(crate) static NATIVE_TEST_LOCK: AsyncMutex<()> = AsyncMutex::const_new(());
// The SDK retains uncertain NIXL mappings. Both backends keep the pool budget; cuObject also retains its active token here.
pub(super) type Budget = Arc<SemaphorePermit<'static>>;
static QUARANTINE: Mutex<Vec<(Option<Buffer>, Budget)>> = Mutex::new(Vec::new());

fn window_size(required: u64) -> usize {
    let required = required.clamp(SMALL_WINDOW as u64, WINDOW as u64) as usize;
    required.next_power_of_two().min(WINDOW)
}

#[derive(Default)]
struct ActivePools {
    ordinary: Option<Arc<Pool>>,
    wide: Option<Arc<Pool>>,
    // A failed wide registration keeps this size and larger sizes on the original
    // two-window policy for this transport's lifetime.
    narrow_from: Option<usize>,
}

impl ActivePools {
    fn lookup(&self, size: usize, requested: usize) -> (usize, Option<Arc<Pool>>) {
        let capacity = if self.narrow_from.is_some_and(|limit| size >= limit) {
            WINDOWS_PER_POOL
        } else {
            requested
        };
        // Prefer the matching pool. A smaller-capacity pool can still serve a
        // full read if the wider registration fails or the budget is full.
        let (preferred, fallback) = if capacity == WINDOWS_PER_POOL {
            (&self.ordinary, &self.wide)
        } else {
            (&self.wide, &self.ordinary)
        };
        let compatible = preferred
            .iter()
            .chain(fallback)
            .find(|pool| pool.size >= size && *pool.lost.borrow() < pool.capacity)
            .cloned();
        (capacity, compatible)
    }
}

pub(crate) struct Pools {
    backend: RdmaBackend,
    active: Arc<AsyncMutex<ActivePools>>,
    registration: Arc<AsyncMutex<()>>,
    ordinary_windows: Arc<Semaphore>,
    full_read_windows: Arc<Semaphore>,
}

impl Default for Pools {
    fn default() -> Self {
        Self::new(RdmaBackend::default())
    }
}

impl Pools {
    pub(crate) fn new(backend: RdmaBackend) -> Self {
        Self {
            backend,
            active: Arc::default(),
            registration: Arc::default(),
            ordinary_windows: Arc::new(Semaphore::new(WINDOWS_PER_POOL)),
            full_read_windows: Arc::new(Semaphore::new(FULL_READ_WINDOWS)),
        }
    }

    pub(crate) async fn reserve(&self, required: u64) -> Result<Window> {
        self.reserve_with_capacity(required, WINDOWS_PER_POOL, WINDOW_WAIT, Pool::open)
            .await
    }

    pub(crate) async fn reserve_read(&self, required: u64, object_size: u64) -> Result<Window> {
        let capacity = if self.backend == RdmaBackend::Nixl
            && required == object_size
            && matches!(object_size, 4_194_304 | 8_388_608 | 16_777_216)
        {
            FULL_READ_WINDOWS
        } else {
            WINDOWS_PER_POOL
        };
        self.reserve_with_capacity(required, capacity, WINDOW_WAIT, Pool::open)
            .await
    }

    async fn reserve_with_capacity(
        &self,
        required: u64,
        capacity: usize,
        mut wait: Duration,
        open: impl Fn(RdmaBackend, usize, usize, Budget) -> Result<Arc<Pool>> + Clone + Send + 'static,
    ) -> Result<Window> {
        let size = window_size(required);
        let permit = if self.backend == RdmaBackend::Nixl {
            // Acquire before registration so requests waiting for a window
            // cannot keep registering new pools while older reads are active.
            let limit = if capacity == WINDOWS_PER_POOL {
                &self.ordinary_windows
            } else {
                &self.full_read_windows
            };
            let started = Instant::now();
            let permit = tokio::time::timeout(wait, limit.clone().acquire_owned())
                .await
                .map_err(|_| Error::General("Timed out waiting for a registered window".into()))?
                .expect("window semaphore remains open");
            wait = wait.saturating_sub(started.elapsed());
            Some(permit)
        } else {
            None
        };
        loop {
            let (needed, compatible) = self.active.lock().await.lookup(size, capacity);
            let pool = match compatible {
                Some(pool) if pool.capacity >= needed => pool,
                _ => self.register_pool(size, capacity, open.clone()).await?,
            };
            if let Some(mut window) = pool.reserve(wait).await? {
                window._permit = permit;
                return Ok(window);
            }
        }
    }

    async fn register_pool(
        &self,
        size: usize,
        requested: usize,
        open: impl Fn(RdmaBackend, usize, usize, Budget) -> Result<Arc<Pool>> + Send + 'static,
    ) -> Result<Arc<Pool>> {
        // Only registrations queue here. Compatible traffic keeps using the active pool.
        let registration = self.registration.clone().lock_owned().await;
        let (capacity, compatible) = self.active.lock().await.lookup(size, requested);
        if let Some(pool) = compatible.as_ref().filter(|pool| pool.capacity >= capacity) {
            return Ok(pool.clone());
        }
        let Ok(permit) = AGENTS.try_acquire() else {
            return compatible
                .ok_or_else(|| Error::General("RDMA registered memory budget exhausted".into()));
        };

        let backend = self.backend;
        let active = self.active.clone();
        tokio::task::spawn_blocking(move || {
            // A cancelled waiter cannot stop native registration. Publish its result
            // before allowing another caller to register the same windows.
            let _registration = registration;
            let budget = Arc::new(permit);
            let (opened, wide_failed) = match open(backend, size, capacity, budget.clone()) {
                Err(wide) if capacity > WINDOWS_PER_POOL => {
                    let narrow = match compatible {
                        Some(pool) => Ok(pool),
                        None => open(backend, size, WINDOWS_PER_POOL, budget).map_err(|narrow| {
                            Error::General(format!(
                                "Could not register four RDMA windows ({wide}) or two ({narrow})"
                            ))
                        }),
                    };
                    (narrow, true)
                }
                result => (result, false),
            };
            let mut state = active.blocking_lock();
            if wide_failed {
                state.narrow_from = Some(state.narrow_from.map_or(size, |limit| limit.min(size)));
            }
            let pool = opened?;
            let retired = if pool.capacity == WINDOWS_PER_POOL {
                (state.ordinary.replace(pool.clone()), None)
            } else {
                // A wide pool can replace ordinary windows only if it also
                // covers their size. Keep larger windows for uploads and ranges.
                let redundant = state.ordinary.take_if(|old| old.size <= pool.size);
                (state.wide.replace(pool.clone()), redundant)
            };
            drop(state);
            drop(retired);
            Ok(pool)
        })
        .await
        .map_err(|_| Error::General("RDMA registration was interrupted".into()))?
    }
}

struct Pool {
    size: usize,
    capacity: usize,
    free: Mutex<Vec<Buffer>>,
    available: Semaphore,
    lost: watch::Sender<usize>,
    budget: Budget,
}

impl Pool {
    fn open(
        backend: RdmaBackend,
        size: usize,
        capacity: usize,
        budget: Budget,
    ) -> Result<Arc<Self>> {
        let buffers = buffer::register(backend, size, capacity, &budget)?;
        Ok(Arc::new(Self {
            size,
            capacity,
            free: Mutex::new(buffers),
            available: Semaphore::new(capacity),
            lost: watch::Sender::new(0),
            budget,
        }))
    }

    async fn reserve(self: &Arc<Self>, wait: Duration) -> Result<Option<Window>> {
        let mut lost = self.lost.subscribe();
        tokio::select! {
            biased;
            _ = lost.wait_for(|count| *count == self.capacity) => Ok(None),
            result = tokio::time::timeout(wait, self.available.acquire()) => {
                let permit = result
                    .map_err(|_| Error::General("Timed out waiting for a registered window".into()))?
                    .expect("registration semaphore remains open");
                let buffer = self.free.lock().unwrap_or_else(|e| e.into_inner())
                    .pop().expect("each permit owns a free window");
                permit.forget();
                Ok(Some(Window { buffer: Some(buffer), pool: self.clone(), len: 0, _permit: None }))
            }
        }
    }
}

pub(crate) struct Window {
    _permit: Option<OwnedSemaphorePermit>,
    buffer: Option<Buffer>,
    pool: Arc<Pool>,
    len: usize,
}
impl Window {
    pub(crate) fn buffer(&mut self) -> &mut Buffer {
        self.buffer.as_mut().expect("owned window")
    }

    pub(crate) fn len(&self) -> usize {
        self.len
    }

    pub(crate) fn finish_read(&mut self, len: usize) -> Result<()> {
        if len > self.pool.size {
            return Err(Error::General(
                "Received length exceeds the registered window".into(),
            ));
        }
        self.len = len;
        Ok(())
    }

    #[cfg(feature = "nixl")]
    pub(crate) fn is_nixl(&self) -> bool {
        matches!(self.buffer, Some(Buffer::Nixl(_)))
    }

    pub(crate) fn expose(
        mut self,
        _method: &Method,
        len: usize,
        _headers: &mut HeaderMap,
    ) -> Result<Exposed> {
        match self.buffer.take().expect("owned window") {
            #[cfg(feature = "nixl")]
            Buffer::Nixl(idle) => {
                let mut exposed = Exposed {
                    window: Some(self),
                    transfer: None,
                };
                exposed.transfer = Some(idle.begin(len).map_err(buffer::nixl_error)?);
                Ok(exposed)
            }
            #[cfg(feature = "cuobject")]
            Buffer::CuObject(mut host) => {
                let result = host.describe(_method, len.max(1), _headers);
                self.buffer = Some(Buffer::CuObject(host));
                let exposed = Exposed {
                    window: Some(self),
                    #[cfg(feature = "nixl")]
                    transfer: None,
                };
                if let Err(error) = result {
                    exposed.finished()?;
                    return Err(error);
                }
                Ok(exposed)
            }
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        if let Some(buffer) = self.buffer.take() {
            self.pool
                .free
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(buffer);
            self.pool.available.add_permits(1);
        }
    }
}

pub(crate) struct Exposed {
    window: Option<Window>,
    #[cfg(feature = "nixl")]
    transfer: Option<rustfs_nixl::ClientWindowTransfer>,
}

impl Exposed {
    fn window_mut(&mut self) -> &mut Window {
        self.window.as_mut().expect("owned transfer")
    }

    #[cfg(feature = "nixl")]
    pub(crate) async fn exchange_nixl(
        &mut self,
        http: &rustfs_nixl::ClientWindowHttp,
        request: rc_s3::data_transport::NixlSigningRequest,
    ) -> Result<rustfs_nixl::ClientWindowResponse> {
        let transfer = self.transfer.take().expect("pending NIXL transfer");
        let mut response = transfer
            .exchange(http, request.request, &request.credentials, &request.region)
            .await
            .map_err(buffer::nixl_error)?;
        self.window_mut().buffer = response.window.take().map(Buffer::Nixl);
        Ok(response)
    }

    pub(crate) fn finished(mut self) -> Result<Window> {
        match self.window_mut().buffer.as_mut() {
            #[cfg(feature = "nixl")]
            Some(Buffer::Nixl(_)) => {}
            #[cfg(feature = "cuobject")]
            Some(Buffer::CuObject(host)) => host.release_token()?,
            None => {
                return Err(Error::General(
                    "NIXL did not confirm the registered window is idle".into(),
                ));
            }
        }
        Ok(self.window.take().expect("owned transfer"))
    }
}

impl Drop for Exposed {
    fn drop(&mut self) {
        if let Some(mut window) = self.window.take() {
            #[cfg(feature = "nixl")]
            if window.is_nixl() {
                // The SDK has returned an idle window after checking the peer's response.
                return;
            }
            window.pool.lost.send_modify(|lost| *lost += 1);
            QUARANTINE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((window.buffer.take(), Arc::clone(&window.pool.budget)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn failed_registration_preserves_both_causes_and_suppresses_wide_retries() {
        let _guard = NATIVE_TEST_LOCK.lock().await;
        static OPENS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
        fn reject(_: RdmaBackend, _: usize, capacity: usize, _: Budget) -> Result<Arc<Pool>> {
            OPENS.lock().unwrap().push(capacity);
            Err(Error::General(format!("denied {capacity} windows")))
        }
        let pools = Pools::new(RdmaBackend::Nixl);
        let both = pools
            .reserve_with_capacity(8 << 20, 4, WINDOW_WAIT, reject)
            .await;
        assert!(
            matches!(both, Err(Error::General(e)) if e.contains("denied 4 windows") && e.contains("denied 2 windows"))
        );
        for size in [8 << 20, 16 << 20] {
            let failed = pools
                .reserve_with_capacity(size, 4, WINDOW_WAIT, reject)
                .await;
            assert!(matches!(failed, Err(Error::General(e)) if e == "denied 2 windows"));
        }
        let smaller = pools
            .reserve_with_capacity(4 << 20, 4, WINDOW_WAIT, reject)
            .await;
        assert!(smaller.is_err());
        assert_eq!(*OPENS.lock().unwrap(), [4, 2, 2, 2, 4, 2]);
        let active = pools.active.lock().await;
        assert!(active.ordinary.is_none() && active.wide.is_none());
    }

    #[cfg(feature = "nixl")]
    #[tokio::test]
    async fn mixed_sizes_reuse_both_registrations() {
        let _guard = NATIVE_TEST_LOCK.lock().await;
        let pools = Pools::new(RdmaBackend::Nixl);
        let large = 64 << 20;
        let small = 4 << 20;
        let upload = pools.reserve(large).await.unwrap();
        let read = pools.reserve_read(small, small).await.unwrap();
        assert_eq!(upload.pool.capacity, 2);
        assert_eq!(read.pool.capacity, 4);

        // Other clients may consume the remaining registration budget.
        let _held = AGENTS
            .try_acquire_many(AGENTS.available_permits().try_into().unwrap())
            .unwrap();
        for _ in 0..8 {
            let range = pools.reserve_read(large, large * 2).await.unwrap();
            assert!(Arc::ptr_eq(&range.pool, &upload.pool));
            let next = pools.reserve_read(small, small).await.unwrap();
            assert!(Arc::ptr_eq(&next.pool, &read.pool));
        }
    }

    #[cfg(feature = "nixl")]
    #[tokio::test]
    async fn mixed_full_reads_share_one_limit_across_pool_upgrades() {
        let _guard = NATIVE_TEST_LOCK.lock().await;
        let pools = Pools::new(RdmaBackend::Nixl);
        let small = 4 << 20;
        let large = 8 << 20;
        let first = pools.reserve_read(small, small).await.unwrap();
        let mut reads = Vec::new();
        for _ in 0..3 {
            reads.push(pools.reserve_read(large, large).await.unwrap());
        }
        // The new pool still has a free window while the old pool serves the first read.
        let fifth = pools.reserve_read(small, small);
        tokio::pin!(fifth);
        tokio::select! {
            biased;
            _ = &mut fifth => panic!("a fifth full read bypassed the client limit"),
            _ = std::future::ready(()) => {}
        }
        drop(first);
        let next = fifth.await.unwrap();
        assert!(Arc::ptr_eq(&next.pool, &reads[0].pool));
    }

    #[cfg(feature = "nixl")]
    #[tokio::test]
    async fn ordinary_requests_progress_during_a_parked_upgrade() {
        let _guard = NATIVE_TEST_LOCK.lock().await;
        let size = 4 << 20;
        for (fail, cancel) in [(false, false), (true, false), (false, true)] {
            let pools = Arc::new(Pools::new(RdmaBackend::Nixl));
            let original = pools.reserve(size).await.unwrap().pool.clone();
            let (started, ready) = tokio::sync::oneshot::channel();
            let (release, resume) = std::sync::mpsc::channel();
            let gate = Arc::new(Mutex::new(Some((started, resume))));
            let worker = pools.clone();
            let upgrade = tokio::spawn(async move {
                worker
                    .reserve_with_capacity(
                        size,
                        4,
                        WINDOW_WAIT,
                        move |backend, bytes, count, budget| {
                            assert_eq!(count, 4);
                            let (started, resume) =
                                gate.lock().unwrap().take().expect("single upgrade");
                            started.send(()).unwrap();
                            resume.recv_timeout(WINDOW_WAIT).unwrap();
                            if fail {
                                return Err(Error::General("simulated registration limit".into()));
                            }
                            Pool::open(backend, bytes, count, budget)
                        },
                    )
                    .await
            });
            ready.await.unwrap();
            let upgrade = if cancel {
                upgrade.abort();
                assert!(matches!(upgrade.await, Err(error) if error.is_cancelled()));
                None
            } else {
                Some(upgrade)
            };
            let (upload, range) = tokio::time::timeout(Duration::from_secs(5), async {
                let upload = pools.reserve(size).await.unwrap();
                let range = pools.reserve_read(size, size * 2).await.unwrap();
                (upload, range)
            })
            .await
            .expect("idle windows must remain usable before registration resumes");
            assert!(Arc::ptr_eq(&original, &upload.pool));
            assert!(Arc::ptr_eq(&original, &range.pool));
            drop((upload, range));

            // A second full GET must wait for this registration even if its caller cancelled.
            let next = pools.reserve_with_capacity(size, 4, WINDOW_WAIT, |_, _, _, _| {
                panic!("duplicate registration")
            });
            tokio::pin!(next);
            tokio::select! {
                biased;
                _ = &mut next => panic!("upgrade is still parked"),
                _ = std::future::ready(()) => {}
            }
            release.send(()).unwrap();
            let next = next.await.unwrap();
            if let Some(first) = upgrade {
                assert!(Arc::ptr_eq(&first.await.unwrap().unwrap().pool, &next.pool));
            }
            assert_eq!(next.pool.capacity, if fail { 2 } else { 4 });
            assert_eq!(Arc::ptr_eq(&original, &next.pool), fail);
        }
    }

    #[cfg(feature = "nixl")]
    #[tokio::test]
    #[ignore = "requires the native NIXL runtime and an active RDMA device"]
    async fn failed_wide_registration_reuses_or_creates_a_real_two_window_pool() {
        let _guard = NATIVE_TEST_LOCK.lock().await;
        static OPENS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
        fn reject_wide(
            backend: RdmaBackend,
            size: usize,
            capacity: usize,
            budget: Budget,
        ) -> Result<Arc<Pool>> {
            OPENS.lock().unwrap().push(capacity);
            if capacity == 4 {
                Err(Error::General("simulated registration limit".to_owned()))
            } else {
                Pool::open(backend, size, capacity, budget)
            }
        }
        let size = 16 << 20;
        for existing in [false, true] {
            OPENS.lock().unwrap().clear();
            let pools = Pools::new(RdmaBackend::Nixl);
            let mut old = if existing {
                Some(pools.reserve(size).await.unwrap())
            } else {
                None
            };
            if let Some(window) = old.as_mut() {
                window.buffer().write_at(0, &[27]).unwrap();
            }
            let read = pools
                .reserve_with_capacity(size, 4, WINDOW_WAIT, reject_wide)
                .await
                .unwrap();
            assert_eq!(read.pool.capacity, 2);
            let baseline = read.pool.clone();
            if let Some(window) = old.as_mut() {
                assert!(Arc::ptr_eq(&window.pool, &baseline));
                assert_eq!(
                    window
                        .buffer()
                        .received(1)
                        .unwrap()
                        .next_chunk()
                        .unwrap()
                        .unwrap(),
                    &[27]
                );
            }
            drop((old, read));
            let next = pools
                .reserve_with_capacity(size, 4, WINDOW_WAIT, reject_wide)
                .await
                .unwrap();
            assert!(Arc::ptr_eq(&baseline, &next.pool));
            let other = pools.reserve(size).await.unwrap();
            assert!(Arc::ptr_eq(&baseline, &other.pool));
            assert!(
                tokio::time::timeout(Duration::from_millis(20), pools.reserve_read(size, size))
                    .await
                    .is_err()
            );
            let calls = OPENS.lock().unwrap();
            assert_eq!(
                calls.as_slice(),
                if existing { &[4][..] } else { &[4, 2][..] }
            );
        }
    }

    #[cfg(feature = "nixl")]
    #[tokio::test]
    #[ignore = "requires the native NIXL runtime and an active RDMA device"]
    async fn full_object_reads_share_one_pool_with_two_ordinary_windows() {
        let _guard = NATIVE_TEST_LOCK.lock().await;
        let size = 4 << 20;
        let pools = Pools::new(RdmaBackend::Nixl);
        let mut old_put = pools.reserve(size).await.unwrap();
        assert_eq!(old_put.pool.capacity, 2);
        old_put.buffer().write_at(0, &[37]).unwrap();
        let mut reads = Vec::new();
        for _ in 0..4 {
            reads.push(pools.reserve_read(size, size).await.unwrap());
        }
        assert!(
            reads
                .iter()
                .all(|w| w.pool.capacity == 4 && Arc::ptr_eq(&reads[0].pool, &w.pool))
        );
        for (index, window) in reads.iter_mut().enumerate() {
            window.buffer().write_at(0, &[index as u8]).unwrap();
        }
        for (index, window) in reads.iter_mut().enumerate() {
            assert_eq!(
                window
                    .buffer()
                    .received(1)
                    .unwrap()
                    .next_chunk()
                    .unwrap()
                    .unwrap(),
                &[index as u8]
            );
        }
        assert_eq!(
            old_put
                .buffer()
                .received(1)
                .unwrap()
                .next_chunk()
                .unwrap()
                .unwrap(),
            &[37]
        );
        assert!(!Arc::ptr_eq(&reads[0].pool, &old_put.pool));
        let expiry = Duration::from_millis(30);
        assert!(
            tokio::time::timeout(expiry, pools.reserve_read(size, size))
                .await
                .is_err()
        );
        let active = Arc::downgrade(&reads[0].pool);
        reads.clear();
        let second_put = pools.reserve(size).await.unwrap();
        assert!(Arc::ptr_eq(&second_put.pool, &active.upgrade().unwrap()));
        assert!(
            tokio::time::timeout(expiry, pools.reserve(size))
                .await
                .is_err()
        );
        let exhausted = pools
            .reserve_with_capacity(size, WINDOWS_PER_POOL, expiry, Pool::open)
            .await;
        assert!(
            matches!(exhausted, Err(Error::General(msg)) if msg == "Timed out waiting for a registered window")
        );
        drop(old_put);
        let partial_read = pools.reserve_read(size, 32 << 20).await.unwrap();
        assert!(
            tokio::time::timeout(expiry, pools.reserve(size))
                .await
                .is_err()
        );
        drop((partial_read, second_put));
        for size in [8 << 20, 16 << 20] {
            let w = pools.reserve_read(size, size).await.unwrap();
            assert_eq!(w.pool.capacity, 4);
            assert_eq!(w.pool.size, size as usize);
        }
        drop(pools);
        assert!(active.upgrade().is_none());
    }

    #[cfg(feature = "nixl")]
    #[tokio::test]
    #[ignore = "requires exclusive access to the native registration budget"]
    async fn quota_preserves_existing_buffers_and_quarantine_retires_all_four() {
        let _guard = NATIVE_TEST_LOCK.lock().await;
        use rc_s3::data_transport::{ControlExecutor, ControlRequest, ControlResponse};

        #[derive(Default)]
        struct Peer(Mutex<Vec<http::HeaderValue>>);
        #[async_trait::async_trait]
        impl ControlExecutor for Peer {
            async fn execute_headers(&self, request: ControlRequest) -> Result<ControlResponse> {
                let count = {
                    let mut seen = self.0.lock().unwrap();
                    seen.push(request.headers[rustfs_nixl::NIXL_BUFFER_HEADER].clone());
                    seen.len()
                };
                if count == 5 {
                    return crate::loopback::Receipt(4 << 20)
                        .execute_headers(request)
                        .await;
                }
                Ok(ControlResponse {
                    status: http::StatusCode::OK,
                    headers: HeaderMap::new(),
                })
            }
        }
        let size = 4 << 20;
        let pools = Pools::new(RdmaBackend::Nixl);
        let ordinary = pools.reserve(size).await.unwrap();
        let first = Arc::downgrade(&ordinary.pool);
        drop(ordinary);
        let permits = AGENTS.available_permits();
        let held = AGENTS
            .try_acquire_many(permits.try_into().unwrap())
            .unwrap();
        let fallback = pools.reserve_read(size, size).await.unwrap();
        assert_eq!(fallback.pool.capacity, 2);
        assert!(Arc::ptr_eq(&first.upgrade().unwrap(), &fallback.pool));
        assert!(pools.reserve_read(size * 2, size * 2).await.is_err());
        drop((fallback, held));
        let mut exposed = Vec::new();
        for _ in 0..4 {
            let window = pools.reserve_read(size, size).await.unwrap();
            exposed.push(
                window
                    .expose(&Method::GET, size as usize, &mut HeaderMap::new())
                    .unwrap(),
            );
        }
        let old = Arc::clone(&exposed[0].window.as_ref().unwrap().pool);
        assert!(first.upgrade().is_none());
        let peer = Arc::new(Peer::default());
        for window in &mut exposed {
            crate::loopback::transfer(peer.clone(), Method::GET, window).await;
        }
        assert!(exposed.pop().unwrap().finished().is_err());
        assert_eq!(*old.lost.borrow(), 1);
        assert!(
            tokio::time::timeout(Duration::from_millis(30), pools.reserve_read(size, size))
                .await
                .is_err()
        );
        drop(exposed);
        assert_eq!(*old.lost.borrow(), 4);
        let fresh = pools.reserve_read(size, size).await.unwrap();
        assert!(!Arc::ptr_eq(&fresh.pool, &old));
        let mut transfer = fresh
            .expose(&Method::GET, size as usize, &mut HeaderMap::new())
            .unwrap();
        crate::loopback::transfer(peer.clone(), Method::GET, &mut transfer).await;
        assert!(transfer.finished().is_ok());
        let seen = peer.0.lock().unwrap();
        assert_eq!(seen.len(), 5);
        assert!(!seen[..4].contains(&seen[4]));
        let retained = QUARANTINE.lock().unwrap();
        assert_eq!(
            retained
                .iter()
                .filter(|(_, budget)| Arc::ptr_eq(budget, &old.budget))
                .count(),
            4
        );
    }
    #[test]
    fn registrations_use_a_bounded_size_class() {
        assert_eq!(window_size(0), SMALL_WINDOW);
        assert_eq!(window_size(SMALL_WINDOW as u64), SMALL_WINDOW);
        assert_eq!(window_size(3 * SMALL_WINDOW as u64), 4 * SMALL_WINDOW);
        assert_eq!(window_size(u64::MAX), WINDOW);
    }

    #[cfg(feature = "nixl")]
    #[tokio::test]
    async fn uncertain_windows_wake_waiters_and_cannot_be_reissued() {
        check_window_lifetime(RdmaBackend::Nixl).await;
    }

    #[cfg(feature = "cuobject")]
    #[tokio::test]
    #[ignore = "requires an NVIDIA cuObject client SDK and an active RDMA device"]
    async fn cuobject_token_survives_cancellation_and_timeout() {
        check_window_lifetime(RdmaBackend::CuObject).await;
    }

    fn observe(exposed: Exposed) -> (Exposed, Option<Arc<std::sync::atomic::AtomicUsize>>) {
        #[cfg(feature = "cuobject")]
        {
            let mut exposed = exposed;
            let release = match exposed.window_mut().buffer.as_mut() {
                Some(Buffer::CuObject(host)) => {
                    assert!(host.writable().is_err());
                    assert!(
                        host.describe(&Method::GET, 1, &mut HeaderMap::new())
                            .is_err()
                    );
                    Some(host.releases.clone())
                }
                _ => None,
            };
            (exposed, release)
        }
        #[cfg(not(feature = "cuobject"))]
        (exposed, None)
    }

    async fn parked_transfer(
        mut exposed: Exposed,
        method: Method,
        started: tokio::sync::oneshot::Sender<()>,
        release: Arc<tokio::sync::Notify>,
    ) -> Result<Window> {
        #[cfg(feature = "nixl")]
        if exposed.transfer.is_some() {
            struct WaitingPeer(
                Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
                Arc<tokio::sync::Notify>,
            );
            #[async_trait::async_trait]
            impl rc_s3::data_transport::ControlExecutor for WaitingPeer {
                async fn execute_headers(
                    &self,
                    req: rc_s3::data_transport::ControlRequest,
                ) -> Result<rc_s3::data_transport::ControlResponse> {
                    self.0.lock().unwrap().take().unwrap().send(()).unwrap();
                    self.1.notified().await;
                    crate::loopback::Receipt(32).execute_headers(req).await
                }
            }
            crate::loopback::transfer(
                Arc::new(WaitingPeer(Mutex::new(Some(started)), release)),
                method,
                &mut exposed,
            )
            .await;
            return exposed.finished();
        }
        started.send(()).unwrap();
        release.notified().await;
        exposed.finished()
    }

    async fn check_window_lifetime(backend: RdmaBackend) {
        let _guard = NATIVE_TEST_LOCK.lock().await;
        let pools = Pools::new(backend);
        let first = pools.reserve(32).await.unwrap();
        let second = pools.reserve(32).await.unwrap();
        let old = first.pool.clone();
        assert!(Arc::ptr_eq(&old, &second.pool));
        let waiting = old.reserve(WINDOW_WAIT);
        tokio::pin!(waiting);
        tokio::select! {
            biased;
            _ = &mut waiting => panic!("both windows are checked out"),
            _ = std::future::ready(()) => {}
        }
        let mut headers = HeaderMap::new();
        let (first, first_releases) =
            observe(first.expose(&Method::GET, 32, &mut headers).unwrap());
        #[cfg(feature = "cuobject")]
        if backend == RdmaBackend::CuObject {
            assert!(headers[crate::nvidia::TOKEN_HEADER].is_sensitive());
        }
        let (started, ready) = tokio::sync::oneshot::channel();
        let release = Arc::new(tokio::sync::Notify::new());
        let cancelled = tokio::spawn(parked_transfer(
            first,
            Method::GET,
            started,
            release.clone(),
        ));
        ready.await.unwrap();
        cancelled.abort();
        assert!(matches!(cancelled.await, Err(e) if e.is_cancelled()));
        release.notify_one();
        let mut put_headers = HeaderMap::new();
        let second = second.expose(&Method::PUT, 32, &mut put_headers).unwrap();
        let (second, second_releases) = observe(second);
        let (started, ready) = tokio::sync::oneshot::channel();
        let release = Arc::new(tokio::sync::Notify::new());
        let mut waiting_for_peer = Box::pin(parked_transfer(
            second,
            Method::PUT,
            started,
            release.clone(),
        ));
        tokio::select! {
            _ = &mut waiting_for_peer => panic!("the peer is still holding the response"),
            result = ready => result.unwrap(),
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(1), waiting_for_peer)
                .await
                .is_err()
        );
        release.notify_one();
        tokio::select! {
            biased;
            result = waiting => assert!(result.unwrap().is_none()),
            _ = std::future::ready(()) => panic!("retiring a pool must wake its waiters immediately"),
        }
        #[cfg(feature = "cuobject")]
        if backend == RdmaBackend::CuObject {
            let retained = QUARANTINE.lock().unwrap();
            for advertised in [
                &headers[crate::nvidia::TOKEN_HEADER],
                &put_headers[crate::nvidia::TOKEN_HEADER],
            ] {
                assert!(retained.iter().any(|(buffer, budget)| Arc::ptr_eq(budget, &old.budget)
                    && matches!(buffer, Some(Buffer::CuObject(host)) if host.holds_token(advertised))));
            }
        }
        let replacement = pools.reserve(3 * SMALL_WINDOW as u64).await.unwrap();
        assert_eq!(replacement.pool.size, 4 * SMALL_WINDOW);
        assert!(!Arc::ptr_eq(&old, &replacement.pool));
        let fresh_pool = replacement.pool.clone();
        let (mut completed, completed_releases) = observe(
            replacement
                .expose(&Method::GET, 32, &mut HeaderMap::new())
                .unwrap(),
        );
        #[cfg(feature = "nixl")]
        if backend == RdmaBackend::Nixl {
            crate::loopback::transfer(
                Arc::new(crate::loopback::Receipt(32)),
                Method::GET,
                &mut completed,
            )
            .await;
        }
        let returned = completed.finished().unwrap();
        if let Some(count) = &completed_releases {
            assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 1);
        }
        drop(returned);
        if backend == RdmaBackend::CuObject {
            for counter in [first_releases, second_releases] {
                assert_eq!(
                    counter.unwrap().load(std::sync::atomic::Ordering::SeqCst),
                    0
                );
            }
            assert_eq!(
                completed_releases
                    .unwrap()
                    .load(std::sync::atomic::Ordering::SeqCst),
                1
            );
        }
        assert_eq!(fresh_pool.available.available_permits(), WINDOWS_PER_POOL);
        assert_eq!(old.available.available_permits(), 0);

        // Retiring a pool with one uncertain transfer must free its idle sibling.
        let window = pools.reserve(32).await.unwrap();
        let pool = Arc::downgrade(&fresh_pool);
        let budget = Arc::downgrade(&fresh_pool.budget);
        drop(
            window
                .expose(&Method::GET, 32, &mut HeaderMap::new())
                .unwrap(),
        );
        drop(fresh_pool);
        drop(pools);
        assert!(pool.upgrade().is_none());
        assert!(budget.upgrade().is_some());
    }
}
