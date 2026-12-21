//! Unified `SimulatorsService` coordinating iOS Simulator and Android Emulator
//! discovery, lifecycle, controls, built-in installation, and per-device locks.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use otto_core::keyed_lock::KeyedLocks;
use tokio::sync::{Mutex, Notify, RwLock};

use crate::android;
use crate::detect::HostDiscovery;
use crate::evidence::{
    is_dispatch_only_state, is_sensitive_key, mask_png_regions, mask_url, sha256_hex,
    SimEvidenceCapture, SimEvidenceCaptureReq, SimEvidenceDeviceProfile, SimEvidenceViewport,
    SimRedaction, SimReplayFixtureReq, SimReplayResult, SimReplayStepKind, SimReplayStepOutcome,
    SimReplayStepStatus, SimReproducibilityMeta,
};
use crate::exec::{
    CommandRunner, HostProbe, LogStreamHandle, SystemCommandRunner, SystemHostProbe,
};
use crate::install::{BeforePublishFn, InstallManager};
use crate::ios;
use crate::types::{
    ActionOkResp, AndroidDeviceProfile, AndroidSystemImage, Appearance, BootSimDeviceReq,
    ClipboardResp, CreateSimDeviceReq, DeviceId, DeviceState, InputAction, OpenSimUrlResp,
    Orientation, Platform, PortForward, ScreenshotData, ScreenshotFormat, SimCatalogResp,
    SimDevice, SimDeviceType, SimDevicesResp, SimInstallReq, SimInstallStatus, SimRuntime,
    SimulatorsStatus, StatusBarReq,
};

const DISCOVERY_CACHE_TTL: Duration = Duration::from_secs(120);
const DEVICE_CACHE_TTL: Duration = Duration::from_secs(3);
const CATALOG_CACHE_TTL: Duration = Duration::from_secs(120);

struct CachedDiscovery {
    at: Instant,
    snapshot: HostDiscovery,
}

struct CachedDeviceList {
    at: Instant,
    gen: u64,
    devices: Vec<SimDevice>,
}

struct CachedIosCatalog {
    at: Instant,
    gen: u64,
    runtimes: Vec<SimRuntime>,
    device_types: Vec<SimDeviceType>,
}

struct CachedAndroidCatalog {
    at: Instant,
    gen: u64,
    system_images: Vec<AndroidSystemImage>,
    device_profiles: Vec<AndroidDeviceProfile>,
}

/// Validated booted device handle centralizing UDID/serial resolution.
#[derive(Clone)]
pub(crate) enum BootedTarget {
    Ios { dev: SimDevice, udid: String },
    Android { dev: SimDevice, serial: String },
}

impl BootedTarget {
    pub(crate) fn id(&self) -> &str {
        match self {
            BootedTarget::Ios { dev, .. } | BootedTarget::Android { dev, .. } => &dev.id,
        }
    }
}

/// Thread-safe facade owning iOS & Android drivers, built-in installer, and locks.
pub struct SimulatorsService {
    runner: Arc<dyn CommandRunner>,
    probe: Arc<dyn HostProbe>,
    cache: Arc<RwLock<Option<CachedDiscovery>>>,
    /// Short-TTL per-platform device listing cache invalidated on lifecycle mutations and errors.
    device_cache: Arc<RwLock<HashMap<Platform, CachedDeviceList>>>,
    /// 120 s single-flight catalog caches (iOS runtimes/device types + Android system images/profiles).
    /// iOS catalog is seeded directly from discovery's `simctl list -j` payload.
    ios_catalog_cache: Arc<RwLock<Option<CachedIosCatalog>>>,
    android_catalog_cache: Arc<RwLock<Option<CachedAndroidCatalog>>>,
    ios_catalog_lock: Arc<Mutex<()>>,
    android_catalog_lock: Arc<Mutex<()>>,
    catalog_cache_gen: Arc<AtomicU64>,
    /// Per-UDID iOS orientation tracked across `set_orientation` calls and screenshot frame dimensions.
    ios_orientations: Arc<RwLock<HashMap<String, Orientation>>>,
    /// Single-flight lock around `detect_all` so older probes never overwrite newer snapshots
    /// and post-install invalidation cannot race an in-flight probe.
    discovery_lock: Arc<Mutex<()>>,
    /// Per-platform single-flight locks coalescing concurrent device-cache misses/refreshes.
    ios_device_lock: Arc<Mutex<()>>,
    android_device_lock: Arc<Mutex<()>>,
    /// Monotonic generation bumped on cache invalidation so in-flight device probes
    /// started before invalidation never store stale snapshots.
    device_cache_gen: Arc<AtomicU64>,
    /// Instance-scoped lock serializing `adb start-server`.
    adb_start_lock: Arc<Mutex<()>>,
    /// Per-device lock preventing overlapping screenshot subprocesses.
    capture_locks: KeyedLocks<String>,
    /// Per-device lock preventing concurrent colliding boot/shutdown/restart calls.
    lifecycle_locks: KeyedLocks<String>,
    /// Per-device activity notifiers waking idle screencast producers on input/changes.
    activity_notifiers: Arc<RwLock<HashMap<String, Arc<Notify>>>>,
    /// Shared capture producers keyed by `(device_id, format)`.
    stream_hub: Arc<crate::ws::StreamHub>,
    installer: Arc<InstallManager>,
}

impl Default for SimulatorsService {
    fn default() -> Self {
        Self::new()
    }
}

impl SimulatorsService {
    pub fn new() -> Self {
        let default_dir = dirs::data_local_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("Otto");
        Self::new_with_data_dir(default_dir)
    }

    pub fn new_with_data_dir(data_dir: PathBuf) -> Self {
        Self::with_deps_and_installer(
            Arc::new(SystemCommandRunner),
            Arc::new(SystemHostProbe),
            Arc::new(InstallManager::new(data_dir)),
        )
    }

    pub fn with_deps(runner: Arc<dyn CommandRunner>, probe: Arc<dyn HostProbe>) -> Self {
        let dir = std::env::temp_dir().join("otto-simulators-test");
        Self::with_deps_and_installer(runner, probe, Arc::new(InstallManager::new(dir)))
    }

    pub fn with_deps_and_installer(
        runner: Arc<dyn CommandRunner>,
        probe: Arc<dyn HostProbe>,
        installer: Arc<InstallManager>,
    ) -> Self {
        Self {
            runner,
            probe,
            cache: Arc::new(RwLock::new(None)),
            device_cache: Arc::new(RwLock::new(HashMap::new())),
            ios_catalog_cache: Arc::new(RwLock::new(None)),
            android_catalog_cache: Arc::new(RwLock::new(None)),
            ios_catalog_lock: Arc::new(Mutex::new(())),
            android_catalog_lock: Arc::new(Mutex::new(())),
            catalog_cache_gen: Arc::new(AtomicU64::new(0)),
            ios_orientations: Arc::new(RwLock::new(HashMap::new())),
            discovery_lock: Arc::new(Mutex::new(())),
            ios_device_lock: Arc::new(Mutex::new(())),
            android_device_lock: Arc::new(Mutex::new(())),
            device_cache_gen: Arc::new(AtomicU64::new(0)),
            adb_start_lock: Arc::new(Mutex::new(())),
            capture_locks: KeyedLocks::new(),
            lifecycle_locks: KeyedLocks::new(),
            activity_notifiers: Arc::new(RwLock::new(HashMap::new())),
            stream_hub: Arc::new(crate::ws::StreamHub::default()),
            installer,
        }
    }

    pub(crate) fn stream_hub(&self) -> &Arc<crate::ws::StreamHub> {
        &self.stream_hub
    }

    pub(crate) async fn activity_notifier(&self, device_id: &str) -> Arc<Notify> {
        if let Some(n) = self.activity_notifiers.read().await.get(device_id) {
            return n.clone();
        }
        let mut guard = self.activity_notifiers.write().await;
        guard
            .entry(device_id.to_string())
            .or_insert_with(|| Arc::new(Notify::new()))
            .clone()
    }

    pub(crate) async fn notify_device_activity(&self, device_id: &str) {
        if let Some(n) = self.activity_notifiers.read().await.get(device_id) {
            n.notify_waiters();
        }
    }

    async fn discovery(&self, refresh: bool) -> HostDiscovery {
        self.discovery_with_seed(refresh).await.0
    }

    async fn discovery_with_seed(&self, refresh: bool) -> (HostDiscovery, bool) {
        if !refresh {
            if let Some(cached) = self.cache.read().await.as_ref() {
                if cached.at.elapsed() < DISCOVERY_CACHE_TTL {
                    return (cached.snapshot.clone(), false);
                }
            }
        }
        let _flight = self.discovery_lock.lock().await;
        if !refresh {
            if let Some(cached) = self.cache.read().await.as_ref() {
                if cached.at.elapsed() < DISCOVERY_CACHE_TTL {
                    return (cached.snapshot.clone(), false);
                }
            }
        }
        let dev_start_gen = self.device_cache_gen.load(Ordering::Acquire);
        let cat_start_gen = self.catalog_cache_gen.load(Ordering::Acquire);
        let managed = self.installer.managed_sdk_dir();
        let probe_for_fs = self.probe.clone();
        let managed_for_fs = managed.clone();
        let (ios_fs, android_fs) = tokio::task::spawn_blocking(move || {
            let ios = crate::detect::ios::probe_ios_fs(probe_for_fs.as_ref());
            let android = crate::detect::android::probe_android_fs(
                probe_for_fs.as_ref(),
                Some(&managed_for_fs),
            );
            (ios, android)
        })
        .await
        .unwrap_or_else(|_| {
            (
                crate::detect::ios::probe_ios_fs(self.probe.as_ref()),
                crate::detect::android::probe_android_fs(self.probe.as_ref(), Some(&managed)),
            )
        });
        let ((ios_tools, ios, simctl_payload), (android_tools, android)) = tokio::join!(
            crate::detect::ios::detect_ios_with_fs_and_payload(self.runner.as_ref(), ios_fs),
            crate::detect::android::detect_android_with_fs(
                self.runner.as_ref(),
                self.adb_start_lock.as_ref(),
                android_fs,
            ),
        );
        let fresh = HostDiscovery {
            ios_tools,
            android_tools,
            status: SimulatorsStatus {
                ios,
                android,
                checked_at: chrono::Utc::now().to_rfc3339(),
            },
        };
        let now = Instant::now();
        let mut ios_seeded = false;
        if let Some(payload) = simctl_payload {
            let orientations = self.ios_orientations.read().await.clone();
            let devices =
                ios::devices_from_payload(&payload, fresh.ios_tools.idb.is_some(), &orientations);
            if self.device_cache_gen.load(Ordering::Acquire) == dev_start_gen {
                self.device_cache.write().await.insert(
                    Platform::Ios,
                    CachedDeviceList {
                        at: now,
                        gen: dev_start_gen,
                        devices,
                    },
                );
                ios_seeded = true;
            }
            let (runtimes, device_types) = ios::catalog_from_payload(&payload);
            if self.catalog_cache_gen.load(Ordering::Acquire) == cat_start_gen {
                *self.ios_catalog_cache.write().await = Some(CachedIosCatalog {
                    at: now,
                    gen: cat_start_gen,
                    runtimes,
                    device_types,
                });
            }
        }
        if refresh {
            *self.android_catalog_cache.write().await = None;
        }
        *self.cache.write().await = Some(CachedDiscovery {
            at: now,
            snapshot: fresh.clone(),
        });
        (fresh, ios_seeded)
    }

    async fn invalidate_cache(&self) {
        let _flight = self.discovery_lock.lock().await;
        *self.cache.write().await = None;
        self.device_cache_gen.fetch_add(1, Ordering::AcqRel);
        self.device_cache.write().await.clear();
        self.catalog_cache_gen.fetch_add(1, Ordering::AcqRel);
        *self.ios_catalog_cache.write().await = None;
        *self.android_catalog_cache.write().await = None;
    }

    pub(crate) async fn invalidate_device_cache(&self) {
        self.device_cache_gen.fetch_add(1, Ordering::AcqRel);
        self.device_cache.write().await.clear();
    }

    /// Record an observed orientation for an iOS simulator UDID and update any
    /// cached device entry in place so subsequent normalized taps scale accurately.
    pub(crate) async fn record_ios_orientation(&self, udid: &str, orientation: Orientation) {
        if orientation == Orientation::Unknown {
            return;
        }
        self.ios_orientations
            .write()
            .await
            .insert(udid.to_string(), orientation);
        if let Some(cached) = self.device_cache.write().await.get_mut(&Platform::Ios) {
            for dev in &mut cached.devices {
                if dev.udid.as_deref() == Some(udid) {
                    dev.orientation = orientation;
                }
            }
        }
    }

    async fn update_ios_orientation_from_frame(&self, udid: &str, width: u32, height: u32) {
        if width == 0 || height == 0 || width == height {
            return;
        }
        let current = self.ios_orientations.read().await.get(udid).copied();
        if width > height {
            if !current.is_some_and(Orientation::is_landscape) {
                self.record_ios_orientation(udid, Orientation::Landscape)
                    .await;
            }
        } else if current.is_some_and(Orientation::is_landscape) {
            self.record_ios_orientation(udid, Orientation::Portrait)
                .await;
        }
    }

    pub async fn install_status(&self) -> SimInstallStatus {
        self.installer.status().await
    }

    pub async fn start_install(&self, req: SimInstallReq) -> otto_core::Result<SimInstallStatus> {
        // Acquire `discovery_lock` and clear caches synchronously BEFORE InstallManager
        // publishes terminal status so an in-flight probe cannot overwrite with stale state.
        let cache = self.cache.clone();
        let device_cache = self.device_cache.clone();
        let device_cache_gen = self.device_cache_gen.clone();
        let ios_catalog_cache = self.ios_catalog_cache.clone();
        let android_catalog_cache = self.android_catalog_cache.clone();
        let catalog_cache_gen = self.catalog_cache_gen.clone();
        let discovery_lock = self.discovery_lock.clone();
        let before_publish: BeforePublishFn = Arc::new(move || {
            let cache = cache.clone();
            let device_cache = device_cache.clone();
            let device_cache_gen = device_cache_gen.clone();
            let ios_catalog_cache = ios_catalog_cache.clone();
            let android_catalog_cache = android_catalog_cache.clone();
            let catalog_cache_gen = catalog_cache_gen.clone();
            let discovery_lock = discovery_lock.clone();
            Box::pin(async move {
                let _flight = discovery_lock.lock().await;
                *cache.write().await = None;
                device_cache_gen.fetch_add(1, Ordering::AcqRel);
                device_cache.write().await.clear();
                catalog_cache_gen.fetch_add(1, Ordering::AcqRel);
                *ios_catalog_cache.write().await = None;
                *android_catalog_cache.write().await = None;
            })
        });
        self.installer
            .start(
                req,
                self.runner.clone(),
                self.probe.clone(),
                self.adb_start_lock.clone(),
                before_publish,
            )
            .await
    }

    pub async fn cancel_install(&self) -> SimInstallStatus {
        let st = self.installer.cancel().await;
        self.invalidate_cache().await;
        st
    }

    pub async fn status(&self, refresh: bool) -> SimulatorsStatus {
        self.discovery(refresh).await.status
    }

    async fn list_platform_devices(
        &self,
        platform: Platform,
        disc: &HostDiscovery,
        refresh: bool,
    ) -> otto_core::Result<Vec<SimDevice>> {
        if !refresh {
            if let Some(cached) = self.device_cache.read().await.get(&platform) {
                if cached.at.elapsed() < DEVICE_CACHE_TTL {
                    return Ok(cached.devices.clone());
                }
            }
        }
        let requested_at = Instant::now();
        let flight_lock = match platform {
            Platform::Ios => &self.ios_device_lock,
            Platform::Android => &self.android_device_lock,
        };
        let _flight = flight_lock.lock().await;
        let start_gen = self.device_cache_gen.load(Ordering::Acquire);
        if let Some(cached) = self.device_cache.read().await.get(&platform) {
            let satisfied = if refresh {
                cached.gen == start_gen && cached.at >= requested_at
            } else {
                cached.at.elapsed() < DEVICE_CACHE_TTL
            };
            if satisfied {
                return Ok(cached.devices.clone());
            }
        }
        let fresh = match platform {
            Platform::Ios => {
                let cat_gen = self.catalog_cache_gen.load(Ordering::Acquire);
                let orientations = self.ios_orientations.read().await.clone();
                let (devices, (runtimes, device_types)) = ios::list_devices_and_catalog(
                    self.runner.as_ref(),
                    &disc.ios_tools,
                    &orientations,
                )
                .await?;
                if disc.ios_tools.simctl_ok
                    && self.catalog_cache_gen.load(Ordering::Acquire) == cat_gen
                {
                    *self.ios_catalog_cache.write().await = Some(CachedIosCatalog {
                        at: Instant::now(),
                        gen: cat_gen,
                        runtimes,
                        device_types,
                    });
                }
                devices
            }
            Platform::Android => {
                android::list_devices(
                    self.runner.as_ref(),
                    self.probe.as_ref(),
                    self.adb_start_lock.as_ref(),
                    &disc.android_tools,
                )
                .await?
            }
        };
        if self.device_cache_gen.load(Ordering::Acquire) == start_gen {
            self.device_cache.write().await.insert(
                platform,
                CachedDeviceList {
                    at: Instant::now(),
                    gen: start_gen,
                    devices: fresh.clone(),
                },
            );
        }
        Ok(fresh)
    }

    pub async fn list_devices(
        &self,
        platform: Option<Platform>,
        state: Option<DeviceState>,
        refresh: bool,
    ) -> otto_core::Result<SimDevicesResp> {
        let (disc, ios_seeded) = self.discovery_with_seed(refresh).await;
        let ios_refresh = refresh && !ios_seeded;
        let mut devices = Vec::new();
        let mut ios_error = None;
        let mut android_error = None;
        match platform {
            None => {
                let (ios_res, and_res) = tokio::join!(
                    self.list_platform_devices(Platform::Ios, &disc, ios_refresh),
                    self.list_platform_devices(Platform::Android, &disc, refresh),
                );
                match ios_res {
                    Ok(ios_devs) => devices.extend(ios_devs),
                    Err(err) => {
                        if matches!(err, otto_core::Error::Internal(_)) {
                            tracing::error!(platform = "ios", error = %err, "failed to list iOS simulators");
                        } else {
                            tracing::warn!(platform = "ios", error = %err, "failed to list iOS simulators");
                        }
                        ios_error = Some(err.public_message());
                    }
                }
                match and_res {
                    Ok(and_devs) => devices.extend(and_devs),
                    Err(err) => {
                        if matches!(err, otto_core::Error::Internal(_)) {
                            tracing::error!(platform = "android", error = %err, "failed to list Android devices");
                        } else {
                            tracing::warn!(platform = "android", error = %err, "failed to list Android devices");
                        }
                        android_error = Some(err.public_message());
                    }
                }
            }
            Some(Platform::Ios) => {
                devices.extend(
                    self.list_platform_devices(Platform::Ios, &disc, ios_refresh)
                        .await?,
                );
            }
            Some(Platform::Android) => {
                devices.extend(
                    self.list_platform_devices(Platform::Android, &disc, refresh)
                        .await?,
                );
            }
        }
        if let Some(want_state) = state {
            devices.retain(|d| d.state == want_state);
        }
        Ok(SimDevicesResp {
            devices,
            status: disc.status,
            ios_error,
            android_error,
        })
    }

    async fn cached_ios_catalog(
        &self,
        disc: &HostDiscovery,
    ) -> otto_core::Result<(Vec<SimRuntime>, Vec<SimDeviceType>)> {
        if let Some(cached) = self.ios_catalog_cache.read().await.as_ref() {
            if cached.at.elapsed() < CATALOG_CACHE_TTL {
                return Ok((cached.runtimes.clone(), cached.device_types.clone()));
            }
        }
        let _flight = self.ios_catalog_lock.lock().await;
        let start_gen = self.catalog_cache_gen.load(Ordering::Acquire);
        if let Some(cached) = self.ios_catalog_cache.read().await.as_ref() {
            if cached.gen == start_gen && cached.at.elapsed() < CATALOG_CACHE_TTL {
                return Ok((cached.runtimes.clone(), cached.device_types.clone()));
            }
        }
        let (runtimes, device_types) =
            ios::list_catalog(self.runner.as_ref(), &disc.ios_tools).await?;
        if self.catalog_cache_gen.load(Ordering::Acquire) == start_gen {
            *self.ios_catalog_cache.write().await = Some(CachedIosCatalog {
                at: Instant::now(),
                gen: start_gen,
                runtimes: runtimes.clone(),
                device_types: device_types.clone(),
            });
        }
        Ok((runtimes, device_types))
    }

    async fn cached_android_catalog(
        &self,
        disc: &HostDiscovery,
    ) -> otto_core::Result<(Vec<AndroidSystemImage>, Vec<AndroidDeviceProfile>)> {
        if let Some(cached) = self.android_catalog_cache.read().await.as_ref() {
            if cached.at.elapsed() < CATALOG_CACHE_TTL {
                return Ok((cached.system_images.clone(), cached.device_profiles.clone()));
            }
        }
        let _flight = self.android_catalog_lock.lock().await;
        let start_gen = self.catalog_cache_gen.load(Ordering::Acquire);
        if let Some(cached) = self.android_catalog_cache.read().await.as_ref() {
            if cached.gen == start_gen && cached.at.elapsed() < CATALOG_CACHE_TTL {
                return Ok((cached.system_images.clone(), cached.device_profiles.clone()));
            }
        }
        let (system_images, device_profiles) = android::list_catalog(
            self.runner.as_ref(),
            self.probe.as_ref(),
            &disc.android_tools,
        )
        .await?;
        if self.catalog_cache_gen.load(Ordering::Acquire) == start_gen {
            *self.android_catalog_cache.write().await = Some(CachedAndroidCatalog {
                at: Instant::now(),
                gen: start_gen,
                system_images: system_images.clone(),
                device_profiles: device_profiles.clone(),
            });
        }
        Ok((system_images, device_profiles))
    }

    pub async fn catalog(&self, platform: Option<Platform>) -> otto_core::Result<SimCatalogResp> {
        let disc = self.discovery(false).await;
        let mut resp = SimCatalogResp::default();
        match platform {
            None => {
                let (ios_res, and_res) = tokio::join!(
                    self.cached_ios_catalog(&disc),
                    self.cached_android_catalog(&disc),
                );
                match ios_res {
                    Ok((runtimes, types)) => {
                        resp.ios_runtimes = runtimes;
                        resp.ios_device_types = types;
                    }
                    Err(err) => {
                        tracing::warn!(platform = "ios", error = %err, "failed to load iOS simulator catalog");
                    }
                }
                match and_res {
                    Ok((imgs, profs)) => {
                        resp.android_system_images = imgs;
                        resp.android_device_profiles = profs;
                    }
                    Err(err) => {
                        tracing::warn!(platform = "android", error = %err, "failed to load Android catalog");
                    }
                }
            }
            Some(Platform::Ios) => {
                let (runtimes, types) = self.cached_ios_catalog(&disc).await?;
                resp.ios_runtimes = runtimes;
                resp.ios_device_types = types;
            }
            Some(Platform::Android) => {
                let (imgs, profs) = self.cached_android_catalog(&disc).await?;
                resp.android_system_images = imgs;
                resp.android_device_profiles = profs;
            }
        }
        Ok(resp)
    }

    pub async fn get_device(&self, raw_id: &str) -> otto_core::Result<SimDevice> {
        let parsed = DeviceId::parse(raw_id)?;
        let resp = self
            .list_devices(Some(parsed.platform()), None, false)
            .await?;
        find_matching_device(&resp.devices, &parsed)
            .cloned()
            .ok_or_else(|| otto_core::Error::NotFound(format!("simulator {raw_id} not found")))
    }

    pub async fn create_device(&self, req: CreateSimDeviceReq) -> otto_core::Result<SimDevice> {
        let disc = self.discovery(true).await;
        let created_id = match req {
            CreateSimDeviceReq::Ios {
                name,
                device_type_id,
                runtime_id,
            } => {
                let udid = ios::create_device(
                    self.runner.as_ref(),
                    &disc.ios_tools,
                    &name,
                    &device_type_id,
                    &runtime_id,
                )
                .await?;
                format!("ios:{udid}")
            }
            CreateSimDeviceReq::Android {
                name,
                system_image_id,
                device_profile,
            } => {
                android::create_avd(
                    self.runner.as_ref(),
                    self.probe.as_ref(),
                    &disc.android_tools,
                    &name,
                    &system_image_id,
                    device_profile.as_deref(),
                )
                .await?;
                format!("android:avd:{name}")
            }
        };
        self.invalidate_cache().await;
        self.get_device(&created_id).await
    }

    pub async fn delete_device(&self, raw_id: &str) -> otto_core::Result<()> {
        let parsed = DeviceId::parse(raw_id)?;
        let disc = self.discovery(false).await;
        match parsed {
            DeviceId::IosUdid(udid) => {
                ios::delete_device(self.runner.as_ref(), &disc.ios_tools, &udid).await?;
            }
            DeviceId::AndroidAvd(avd) => {
                android::delete_avd(
                    self.runner.as_ref(),
                    self.probe.as_ref(),
                    &disc.android_tools,
                    &avd,
                )
                .await?;
            }
            DeviceId::AndroidSerial(_) => {
                return Err(otto_core::Error::Invalid(
                    "cannot delete a connected serial device directly; delete by android:avd:<name>"
                        .into(),
                ));
            }
        }
        self.invalidate_cache().await;
        Ok(())
    }

    pub async fn boot_device(
        &self,
        raw_id: &str,
        req: &BootSimDeviceReq,
    ) -> otto_core::Result<SimDevice> {
        let parsed = DeviceId::parse(raw_id)?;
        let _guard = self.lifecycle_locks.lock(&parsed.as_canonical()).await;
        self.boot_device_unlocked(&parsed, raw_id, req).await
    }

    async fn boot_device_unlocked(
        &self,
        parsed: &DeviceId,
        raw_id: &str,
        req: &BootSimDeviceReq,
    ) -> otto_core::Result<SimDevice> {
        let disc = self.discovery(false).await;
        match parsed {
            DeviceId::IosUdid(udid) => {
                ios::boot_device(self.runner.as_ref(), &disc.ios_tools, udid, req).await?;
            }
            DeviceId::AndroidAvd(avd) => {
                android::boot_avd(
                    self.runner.as_ref(),
                    self.probe.as_ref(),
                    self.adb_start_lock.as_ref(),
                    &disc.android_tools,
                    avd,
                    req,
                )
                .await?;
            }
            DeviceId::AndroidSerial(_) => {
                return Err(otto_core::Error::Invalid(
                    "cannot boot by serial; boot an Android AVD via android:avd:<name>".into(),
                ));
            }
        }
        self.invalidate_device_cache().await;
        self.get_device(raw_id).await
    }

    pub async fn shutdown_device(&self, raw_id: &str) -> otto_core::Result<SimDevice> {
        let parsed = DeviceId::parse(raw_id)?;
        let _guard = self.lifecycle_locks.lock(&parsed.as_canonical()).await;
        self.shutdown_device_unlocked(raw_id).await
    }

    async fn shutdown_device_unlocked(&self, raw_id: &str) -> otto_core::Result<SimDevice> {
        let dev = self.get_device(raw_id).await?;
        let disc = self.discovery(false).await;
        match dev.platform {
            Platform::Ios => {
                let udid = dev
                    .udid
                    .as_deref()
                    .ok_or_else(|| otto_core::Error::Invalid("missing iOS UDID".into()))?;
                ios::shutdown_device(self.runner.as_ref(), &disc.ios_tools, udid).await?;
            }
            Platform::Android => {
                if let Some(serial) = dev.serial.as_deref() {
                    android::shutdown_serial(self.runner.as_ref(), &disc.android_tools, serial)
                        .await?;
                }
            }
        }
        self.invalidate_device_cache().await;
        self.get_device(raw_id).await
    }

    pub async fn restart_device(
        &self,
        raw_id: &str,
        req: &BootSimDeviceReq,
    ) -> otto_core::Result<SimDevice> {
        let parsed = DeviceId::parse(raw_id)?;
        // Reject unbootable serial IDs before shutting down the device.
        if matches!(parsed, DeviceId::AndroidSerial(_)) {
            return Err(otto_core::Error::Invalid(
                "cannot restart by serial; restart an Android AVD via android:avd:<name>".into(),
            ));
        }
        let _guard = self.lifecycle_locks.lock(&parsed.as_canonical()).await;
        let _ = self.shutdown_device_unlocked(raw_id).await;
        let mut boot_req = req.clone();
        boot_req.wipe_data = Some(false);
        self.boot_device_unlocked(&parsed, raw_id, &boot_req).await
    }

    pub async fn open_url(
        &self,
        raw_id: &str,
        url: &str,
        auto_forward_localhost: bool,
    ) -> otto_core::Result<OpenSimUrlResp> {
        let target = self.require_booted_target(raw_id).await?;
        let target_id = target.id().to_string();
        let disc = self.discovery(false).await;
        let res = match target {
            BootedTarget::Ios { udid, .. } => {
                ios::open_url(self.runner.as_ref(), &disc.ios_tools, &udid, url).await
            }
            BootedTarget::Android { serial, .. } => {
                android::open_url(
                    self.runner.as_ref(),
                    &disc.android_tools,
                    &serial,
                    url,
                    auto_forward_localhost,
                )
                .await
            }
        };
        if res.is_ok() {
            self.notify_device_activity(&target_id).await;
        }
        res
    }

    pub async fn screenshot(
        &self,
        raw_id: &str,
        format: ScreenshotFormat,
    ) -> otto_core::Result<ScreenshotData> {
        let target = self.require_booted_target(raw_id).await?;
        self.screenshot_target(&target, format).await
    }

    pub(crate) async fn screenshot_target(
        &self,
        target: &BootedTarget,
        format: ScreenshotFormat,
    ) -> otto_core::Result<ScreenshotData> {
        let _guard = self.capture_locks.lock(target.id()).await;
        let disc = self.discovery(false).await;
        let res = match target {
            BootedTarget::Ios { udid, .. } => {
                let shot =
                    ios::screenshot(self.runner.as_ref(), &disc.ios_tools, udid, format).await;
                if let Ok(ref data) = shot {
                    self.update_ios_orientation_from_frame(udid, data.width, data.height)
                        .await;
                }
                shot
            }
            BootedTarget::Android { serial, .. } => {
                android::screenshot(self.runner.as_ref(), &disc.android_tools, serial).await
            }
        };
        if res.is_err() {
            self.invalidate_device_cache().await;
        }
        res
    }

    pub async fn send_input(
        &self,
        raw_id: &str,
        action: &InputAction,
    ) -> otto_core::Result<ActionOkResp> {
        let target = self.require_booted_target(raw_id).await?;
        self.send_input_target(&target, action).await
    }

    pub(crate) async fn send_input_target(
        &self,
        target: &BootedTarget,
        action: &InputAction,
    ) -> otto_core::Result<ActionOkResp> {
        let disc = self.discovery(false).await;
        let res = match target {
            BootedTarget::Ios { dev, udid } => {
                let orientation = self
                    .ios_orientations
                    .read()
                    .await
                    .get(udid)
                    .copied()
                    .unwrap_or(dev.orientation);
                ios::send_input(
                    self.runner.as_ref(),
                    &disc.ios_tools,
                    udid,
                    dev.screen.as_ref(),
                    orientation,
                    action,
                )
                .await
            }
            BootedTarget::Android { dev, serial } => {
                android::send_input(
                    self.runner.as_ref(),
                    &disc.android_tools,
                    serial,
                    dev.screen.as_ref(),
                    dev.orientation,
                    action,
                )
                .await
            }
        };
        if res.is_err() {
            self.invalidate_device_cache().await;
        } else {
            self.notify_device_activity(target.id()).await;
        }
        res
    }

    pub async fn set_orientation(
        &self,
        raw_id: &str,
        orientation: Orientation,
    ) -> otto_core::Result<ActionOkResp> {
        let target = self.require_booted_target(raw_id).await?;
        let target_id = target.id().to_string();
        let disc = self.discovery(false).await;
        match target {
            BootedTarget::Ios { udid, .. } => {
                let res =
                    ios::set_orientation(self.runner.as_ref(), &disc.ios_tools, &udid, orientation)
                        .await?;
                self.record_ios_orientation(&udid, orientation).await;
                self.notify_device_activity(&target_id).await;
                Ok(res)
            }
            BootedTarget::Android { serial, .. } => {
                let res = android::set_orientation(
                    self.runner.as_ref(),
                    &disc.android_tools,
                    &serial,
                    orientation,
                )
                .await?;
                self.invalidate_device_cache().await;
                self.notify_device_activity(&target_id).await;
                Ok(res)
            }
        }
    }

    pub async fn set_appearance(
        &self,
        raw_id: &str,
        appearance: Appearance,
    ) -> otto_core::Result<ActionOkResp> {
        let target = self.require_booted_target(raw_id).await?;
        let target_id = target.id().to_string();
        let disc = self.discovery(false).await;
        let res = match target {
            BootedTarget::Ios { udid, .. } => {
                ios::set_appearance(self.runner.as_ref(), &disc.ios_tools, &udid, appearance).await
            }
            BootedTarget::Android { serial, .. } => {
                android::set_appearance(
                    self.runner.as_ref(),
                    &disc.android_tools,
                    &serial,
                    appearance,
                )
                .await
            }
        };
        if res.is_ok() {
            self.notify_device_activity(&target_id).await;
        }
        res
    }

    pub async fn set_status_bar(
        &self,
        raw_id: &str,
        req: &StatusBarReq,
    ) -> otto_core::Result<ActionOkResp> {
        let udid = self
            .require_booted_ios(
                raw_id,
                "status bar override is only supported on iOS Simulator",
            )
            .await?;
        let disc = self.discovery(false).await;
        ios::set_status_bar(self.runner.as_ref(), &disc.ios_tools, &udid, req).await
    }

    pub async fn get_clipboard(&self, raw_id: &str) -> otto_core::Result<ClipboardResp> {
        let udid = self
            .require_booted_ios(raw_id, "clipboard read is only supported on iOS Simulator")
            .await?;
        let disc = self.discovery(false).await;
        ios::get_clipboard(self.runner.as_ref(), &disc.ios_tools, &udid).await
    }

    pub async fn set_clipboard(&self, raw_id: &str, text: &str) -> otto_core::Result<ActionOkResp> {
        let udid = self
            .require_booted_ios(raw_id, "clipboard write is only supported on iOS Simulator")
            .await?;
        let disc = self.discovery(false).await;
        ios::set_clipboard(self.runner.as_ref(), &disc.ios_tools, &udid, text).await
    }

    pub async fn install_app(&self, raw_id: &str, path: &str) -> otto_core::Result<ActionOkResp> {
        let target = self.require_booted_target(raw_id).await?;
        let disc = self.discovery(false).await;
        match target {
            BootedTarget::Ios { udid, .. } => {
                ios::install_app(
                    self.runner.as_ref(),
                    self.probe.as_ref(),
                    &disc.ios_tools,
                    &udid,
                    path,
                )
                .await
            }
            BootedTarget::Android { serial, .. } => {
                android::install_app(
                    self.runner.as_ref(),
                    self.probe.as_ref(),
                    &disc.android_tools,
                    &serial,
                    path,
                )
                .await
            }
        }
    }

    pub async fn launch_app(
        &self,
        raw_id: &str,
        app_id: &str,
        args: &[String],
    ) -> otto_core::Result<ActionOkResp> {
        let target = self.require_booted_target(raw_id).await?;
        let disc = self.discovery(false).await;
        match target {
            BootedTarget::Ios { udid, .. } => {
                ios::launch_app(self.runner.as_ref(), &disc.ios_tools, &udid, app_id, args).await
            }
            BootedTarget::Android { serial, .. } => {
                android::launch_app(self.runner.as_ref(), &disc.android_tools, &serial, app_id)
                    .await
            }
        }
    }

    pub async fn terminate_app(
        &self,
        raw_id: &str,
        app_id: &str,
    ) -> otto_core::Result<ActionOkResp> {
        let target = self.require_booted_target(raw_id).await?;
        let disc = self.discovery(false).await;
        match target {
            BootedTarget::Ios { udid, .. } => {
                ios::terminate_app(self.runner.as_ref(), &disc.ios_tools, &udid, app_id).await
            }
            BootedTarget::Android { serial, .. } => {
                android::terminate_app(self.runner.as_ref(), &disc.android_tools, &serial, app_id)
                    .await
            }
        }
    }

    pub async fn list_ports(&self, raw_id: &str) -> otto_core::Result<Vec<PortForward>> {
        match self.require_booted_target(raw_id).await? {
            BootedTarget::Ios { .. } => Ok(Vec::new()),
            BootedTarget::Android { serial, .. } => {
                let disc = self.discovery(false).await;
                android::list_port_forwards(self.runner.as_ref(), &disc.android_tools, &serial)
                    .await
            }
        }
    }

    pub async fn add_port_forward(
        &self,
        raw_id: &str,
        remote_port: u16,
        local_port: u16,
    ) -> otto_core::Result<PortForward> {
        let serial = self
            .require_booted_android(
                raw_id,
                "port forwarding (adb reverse) is only needed on Android; iOS Simulator reaches localhost directly",
            )
            .await?;
        let disc = self.discovery(false).await;
        android::add_port_forward(
            self.runner.as_ref(),
            &disc.android_tools,
            &serial,
            remote_port,
            local_port,
        )
        .await
    }

    pub async fn remove_port_forward(
        &self,
        raw_id: &str,
        remote_port: u16,
    ) -> otto_core::Result<()> {
        let serial = self
            .require_booted_android(raw_id, "port forwarding is only supported on Android")
            .await?;
        let disc = self.discovery(false).await;
        android::remove_port_forward(
            self.runner.as_ref(),
            &disc.android_tools,
            &serial,
            remote_port,
        )
        .await
    }

    pub async fn spawn_logs(&self, raw_id: &str) -> otto_core::Result<LogStreamHandle> {
        let target = self.require_booted_target(raw_id).await?;
        let disc = self.discovery(false).await;
        match target {
            BootedTarget::Ios { udid, .. } => {
                ios::spawn_logs(self.runner.as_ref(), &disc.ios_tools, &udid).await
            }
            BootedTarget::Android { serial, .. } => {
                android::spawn_logs(self.runner.as_ref(), &disc.android_tools, &serial).await
            }
        }
    }

    pub async fn recent_logs(
        &self,
        raw_id: &str,
        filter: Option<&str>,
        min_level: Option<crate::ws::LogLevel>,
        max_lines: usize,
    ) -> otto_core::Result<crate::ws::RecentLogsResp> {
        let target = self.require_booted_target(raw_id).await?;
        let device_id = target.id().to_string();
        let disc = self.discovery(false).await;
        let (lines, truncated) = match target {
            BootedTarget::Ios { udid, .. } => {
                let debug =
                    min_level.is_some_and(|l| l.rank() <= crate::ws::LogLevel::Debug.rank());
                ios::controls::recent_logs_ring(
                    self.runner.as_ref(),
                    &disc.ios_tools,
                    &udid,
                    debug,
                    filter,
                    min_level,
                    max_lines,
                )
                .await?
            }
            BootedTarget::Android { serial, .. } => {
                let raw = android::recent_logs(
                    self.runner.as_ref(),
                    &disc.android_tools,
                    &serial,
                    max_lines,
                )
                .await?;
                crate::ws::parse_and_filter_logs(&raw, filter, min_level, max_lines)
            }
        };
        Ok(crate::ws::RecentLogsResp {
            device_id,
            lines,
            truncated,
        })
    }

    pub(crate) async fn resolve_booted_target(
        &self,
        raw_id: &str,
    ) -> otto_core::Result<BootedTarget> {
        self.require_booted_target(raw_id).await
    }

    /// Capture structured, repeatable simulator evidence (device profile,
    /// viewport, masked URL/deep-link, SHA-256 image digest, timestamp, and
    /// reproducibility metadata) ready to attach to a Design Hall review.
    pub async fn capture_evidence(
        &self,
        raw_id: &str,
        req: &SimEvidenceCaptureReq,
    ) -> otto_core::Result<SimEvidenceCapture> {
        let mut redactions: Vec<SimRedaction> = Vec::new();
        let (masked_url, effective_url, forwarded_ports) =
            if let Some(raw_url) = req.url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let open_res = self
                    .open_url(raw_id, raw_url, req.auto_forward_localhost.unwrap_or(true))
                    .await?;
                let (m_url, r1) = mask_url(&open_res.url);
                let (m_eff, _) = mask_url(&open_res.effective_url);
                redactions.extend(r1);
                (Some(m_url), Some(m_eff), open_res.forwarded_ports)
            } else {
                (None, None, Vec::new())
            };

        let target = self.require_booted_target(raw_id).await?;
        let shot = self.screenshot_target(&target, req.format).await?;
        let dev = self.get_device(raw_id).await?;
        let final_bytes = if req.masked_regions.is_empty() {
            shot.bytes
        } else {
            if req.format != ScreenshotFormat::Png || shot.mime != "image/png" {
                return Err(otto_core::Error::Invalid(
                    "cannot mask non-PNG screenshot".into(),
                ));
            }
            let masked_bytes = mask_png_regions(&shot.bytes, &req.masked_regions)?;
            for region in &req.masked_regions {
                redactions.push(SimRedaction {
                    field: format!("image.region.{}", region.label),
                    mask_kind: "pixel_region".into(),
                    reason: region.reason.clone(),
                });
            }
            masked_bytes
        };
        let image_sha256 = sha256_hex(&final_bytes);
        let image_bytes_len = final_bytes.len() as u64;
        let image_b64 = if req.include_image_b64 {
            use base64::Engine;
            Some(base64::engine::general_purpose::STANDARD.encode(&final_bytes))
        } else {
            None
        };

        let viewport = SimEvidenceViewport {
            width: shot.width,
            height: shot.height,
            scale: dev.screen.as_ref().and_then(|s| s.scale),
            dpi: dev.screen.as_ref().and_then(|s| s.dpi),
            orientation: dev.orientation,
        };
        let reproducibility = SimReproducibilityMeta {
            deterministic_seed: req.deterministic_seed,
            locale: req.locale.clone(),
            orientation: dev.orientation,
            appearance: dev.appearance,
            platform: dev.platform,
            capabilities_snapshot: dev.capabilities.clone(),
        };
        let masked = !redactions.is_empty() || !req.masked_regions.is_empty();

        Ok(SimEvidenceCapture {
            evidence_id: otto_core::new_id(),
            surface: "simulator".into(),
            fixture_id: req.fixture_id.clone(),
            fixture_version: req.fixture_version.clone(),
            app_version: req.app_version.clone(),
            device_profile: SimEvidenceDeviceProfile::from_device(&dev),
            viewport,
            url: masked_url,
            effective_url,
            forwarded_ports,
            image_mime: shot.mime,
            image_sha256,
            image_bytes_len,
            image_b64,
            captured_at: shot.captured_at,
            masked,
            redactions,
            masked_regions: req.masked_regions.clone(),
            reproducibility,
        })
    }

    /// Replay a repeatable UI fixture (such as a sign-in flow) against a booted
    /// simulator, masking sensitive inputs, capturing per-step SHA-256
    /// screenshot evidence, pinning the first divergent step, and explicitly
    /// labeling any unsupported simulator interactions.
    pub async fn replay_fixture(
        &self,
        raw_id: &str,
        req: &SimReplayFixtureReq,
    ) -> otto_core::Result<SimReplayResult> {
        let fixture_id = req.fixture_id.trim().to_string();
        if fixture_id.is_empty() {
            return Err(otto_core::Error::Invalid(
                "fixture_id must not be empty".into(),
            ));
        }

        let target = self.require_booted_target(raw_id).await?;
        let dev = self.get_device(raw_id).await?;
        let base_viewport = SimEvidenceViewport {
            width: dev.screen.as_ref().map(|s| s.width).unwrap_or(0),
            height: dev.screen.as_ref().map(|s| s.height).unwrap_or(0),
            scale: dev.screen.as_ref().and_then(|s| s.scale),
            dpi: dev.screen.as_ref().and_then(|s| s.dpi),
            orientation: dev.orientation,
        };

        let mut outcomes = Vec::with_capacity(req.steps.len());
        let mut all_redactions = Vec::new();
        let mut first_divergent_step_index = None;
        let mut unsupported_count = 0usize;
        let mut last_viewport = base_viewport.clone();

        for (idx, step) in req.steps.iter().enumerate() {
            let action = step.kind.action_name().to_string();
            let mut step_inputs = std::collections::BTreeMap::new();
            let mut step_redactions = Vec::new();
            let mut sensitive = false;

            // Check capability & simulator surface support BEFORE executing.
            if let Some((label, reason)) = step.kind.check_unsupported(&dev) {
                unsupported_count += 1;
                if first_divergent_step_index.is_none() {
                    first_divergent_step_index = Some(idx);
                }
                let shot_sha = if step.capture_screenshot && dev.capabilities.screenshot {
                    self.screenshot_target(&target, req.format)
                        .await
                        .ok()
                        .and_then(|s| {
                            last_viewport = SimEvidenceViewport {
                                width: s.width,
                                height: s.height,
                                scale: last_viewport.scale,
                                dpi: last_viewport.dpi,
                                orientation: dev.orientation,
                            };
                            let bytes = if req.masked_regions.is_empty() {
                                s.bytes
                            } else if req.format == ScreenshotFormat::Png && s.mime == "image/png" {
                                mask_png_regions(&s.bytes, &req.masked_regions).ok()?
                            } else {
                                return None;
                            };
                            Some(sha256_hex(&bytes))
                        })
                } else {
                    None
                };
                outcomes.push(SimReplayStepOutcome {
                    index: idx,
                    name: step.name.clone(),
                    action,
                    status: SimReplayStepStatus::Unsupported,
                    unsupported_label: Some(label),
                    unsupported_reason: Some(reason),
                    expected_state: step.expected_state.clone(),
                    actual_state: Some("unsupported".into()),
                    screenshot_sha256: shot_sha,
                    viewport: last_viewport.clone(),
                    inputs: step_inputs,
                    sensitive: false,
                    redactions: step_redactions,
                });
                continue;
            }

            let exec_res: otto_core::Result<(SimReplayStepStatus, Option<String>, Option<String>)> =
                match &step.kind {
                    SimReplayStepKind::OpenUrl {
                        url,
                        auto_forward_localhost,
                    } => {
                        let (masked_u, reds) = mask_url(url);
                        step_inputs.insert("url".into(), masked_u);
                        step_redactions.extend(reds);
                        self.open_url(raw_id, url, auto_forward_localhost.unwrap_or(true))
                            .await
                            .map(|_| (SimReplayStepStatus::Passed, Some("url_opened".into()), None))
                    }
                    SimReplayStepKind::Tap { x, y, normalized } => {
                        step_inputs.insert("x".into(), x.to_string());
                        step_inputs.insert("y".into(), y.to_string());
                        self.send_input_target(
                            &target,
                            &InputAction::Tap {
                                x: *x,
                                y: *y,
                                normalized: *normalized,
                            },
                        )
                        .await
                        .map(|_| (SimReplayStepStatus::Passed, Some("tapped".into()), None))
                    }
                    SimReplayStepKind::Swipe {
                        x1,
                        y1,
                        x2,
                        y2,
                        duration_ms,
                        normalized,
                    } => self
                        .send_input_target(
                            &target,
                            &InputAction::Swipe {
                                x1: *x1,
                                y1: *y1,
                                x2: *x2,
                                y2: *y2,
                                duration_ms: *duration_ms,
                                normalized: *normalized,
                            },
                        )
                        .await
                        .map(|_| (SimReplayStepStatus::Passed, Some("swiped".into()), None)),
                    SimReplayStepKind::InputText {
                        field,
                        text,
                        sensitive: is_sens,
                    } => {
                        let mask_it = *is_sens || is_sensitive_key(field);
                        sensitive = mask_it;
                        if mask_it {
                            step_inputs.insert(field.clone(), "[MASKED]".into());
                            step_redactions.push(SimRedaction {
                                field: format!("step[{idx}].inputs.{field}"),
                                mask_kind: "input".into(),
                                reason: if *is_sens {
                                    "step marked sensitive".into()
                                } else {
                                    format!("sensitive field '{field}' masked")
                                },
                            });
                        } else {
                            step_inputs.insert(field.clone(), text.clone());
                        }
                        self.send_input_target(&target, &InputAction::Text { text: text.clone() })
                            .await
                            .map(|_| {
                                (
                                    SimReplayStepStatus::Passed,
                                    Some("text_entered".into()),
                                    None,
                                )
                            })
                    }
                    SimReplayStepKind::KeyEvent { key } => {
                        step_inputs.insert("key".into(), key.clone());
                        self.send_input_target(&target, &InputAction::KeyEvent { key: key.clone() })
                            .await
                            .map(|_| (SimReplayStepStatus::Passed, Some("key_sent".into()), None))
                    }
                    SimReplayStepKind::CaptureScreen { expected_sha256 } => {
                        let shot = self.screenshot_target(&target, req.format).await?;
                        last_viewport = SimEvidenceViewport {
                            width: shot.width,
                            height: shot.height,
                            scale: last_viewport.scale,
                            dpi: last_viewport.dpi,
                            orientation: dev.orientation,
                        };
                        let final_bytes = if req.masked_regions.is_empty() {
                            shot.bytes
                        } else {
                            if req.format != ScreenshotFormat::Png || shot.mime != "image/png" {
                                return Err(otto_core::Error::Invalid(
                                    "cannot mask non-PNG screenshot".into(),
                                ));
                            }
                            let masked_bytes = mask_png_regions(&shot.bytes, &req.masked_regions)?;
                            for region in &req.masked_regions {
                                step_redactions.push(SimRedaction {
                                    field: format!("step[{idx}].image.region.{}", region.label),
                                    mask_kind: "pixel_region".into(),
                                    reason: region.reason.clone(),
                                });
                            }
                            masked_bytes
                        };
                        let sha = sha256_hex(&final_bytes);
                        let (st, state) = match expected_sha256.as_deref() {
                            Some(exp) if exp != sha => (
                                SimReplayStepStatus::Diverged,
                                format!("screen_sha_mismatch:{sha}"),
                            ),
                            Some(_) => {
                                // Verified screenshot assertion: actual_state matches the
                                // expected application state so downstream design review
                                // comparison stays consistent, while the image digest is
                                // retained separately in `screenshot_sha256`.
                                let verified_state = step
                                    .expected_state
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_string)
                                    .unwrap_or_else(|| format!("screen_captured:{sha}"));
                                (SimReplayStepStatus::Passed, verified_state)
                            }
                            None => (
                                SimReplayStepStatus::Passed,
                                format!("screen_captured:{sha}"),
                            ),
                        };
                        Ok((st, Some(state), Some(sha)))
                    }
                    SimReplayStepKind::Hover { .. }
                    | SimReplayStepKind::RightClick { .. }
                    | SimReplayStepKind::FileUpload { .. }
                    | SimReplayStepKind::KeyboardShortcut { .. } => {
                        unreachable!("handled by check_unsupported above")
                    }
                };

            let (mut status, actual_state, mut screenshot_sha256) = match exec_res {
                Ok(v) => v,
                Err(e) => (
                    SimReplayStepStatus::Failed,
                    Some(format!("error: {}", e.public_message())),
                    None,
                ),
            };

            let mut unsupported_label: Option<String> = None;
            let mut unsupported_reason: Option<String> = None;
            if status == SimReplayStepStatus::Passed && step.kind.is_input_dispatch() {
                if let Some(exp) = step
                    .expected_state
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if !is_dispatch_only_state(exp) {
                        status = SimReplayStepStatus::Unsupported;
                        unsupported_label = Some("unsupported_outcome_check".into());
                        unsupported_reason = Some(format!(
                            "simulator dispatch cannot observe application state '{exp}' without an assertion step"
                        ));
                        unsupported_count += 1;
                    }
                }
            }

            if screenshot_sha256.is_none()
                && (step.capture_screenshot || status != SimReplayStepStatus::Passed)
                && dev.capabilities.screenshot
            {
                if let Ok(shot) = self.screenshot_target(&target, req.format).await {
                    last_viewport = SimEvidenceViewport {
                        width: shot.width,
                        height: shot.height,
                        scale: last_viewport.scale,
                        dpi: last_viewport.dpi,
                        orientation: dev.orientation,
                    };
                    let bytes_opt = if req.masked_regions.is_empty() {
                        Some(shot.bytes)
                    } else if req.format == ScreenshotFormat::Png && shot.mime == "image/png" {
                        mask_png_regions(&shot.bytes, &req.masked_regions).ok()
                    } else {
                        None
                    };
                    if let Some(bytes) = bytes_opt {
                        screenshot_sha256 = Some(sha256_hex(&bytes));
                    }
                }
            }

            if status != SimReplayStepStatus::Passed && first_divergent_step_index.is_none() {
                first_divergent_step_index = Some(idx);
            }

            all_redactions.extend(step_redactions.clone());
            outcomes.push(SimReplayStepOutcome {
                index: idx,
                name: step.name.clone(),
                action,
                status,
                unsupported_label,
                unsupported_reason,
                expected_state: step.expected_state.clone(),
                actual_state,
                screenshot_sha256,
                viewport: last_viewport.clone(),
                inputs: step_inputs,
                sensitive,
                redactions: step_redactions,
            });
        }

        let dev_after = self.get_device(raw_id).await.unwrap_or(dev);
        let masked = !all_redactions.is_empty() || !req.masked_regions.is_empty();
        Ok(SimReplayResult {
            evidence_id: otto_core::new_id(),
            surface: "simulator".into(),
            fixture_id,
            fixture_version: req.fixture_version.clone(),
            app_version: req.app_version.clone(),
            device_profile: SimEvidenceDeviceProfile::from_device(&dev_after),
            viewport: last_viewport,
            captured_at: chrono::Utc::now().to_rfc3339(),
            masked,
            redactions: all_redactions,
            masked_regions: req.masked_regions.clone(),
            reproducibility: SimReproducibilityMeta {
                deterministic_seed: req.deterministic_seed,
                locale: req.locale.clone(),
                orientation: dev_after.orientation,
                appearance: dev_after.appearance,
                platform: dev_after.platform,
                capabilities_snapshot: dev_after.capabilities,
            },
            steps: outcomes,
            first_divergent_step_index,
            unsupported_count,
        })
    }

    async fn require_booted_target(&self, raw_id: &str) -> otto_core::Result<BootedTarget> {
        let dev = self.get_device(raw_id).await?;
        if !dev.state.is_live() {
            return Err(otto_core::Error::Conflict(format!(
                "simulator {} ({}) is not booted (state: {:?})",
                dev.name, dev.id, dev.state
            )));
        }
        match dev.platform {
            Platform::Ios => {
                let udid = dev
                    .udid
                    .clone()
                    .ok_or_else(|| otto_core::Error::Invalid("missing iOS UDID".into()))?;
                Ok(BootedTarget::Ios { dev, udid })
            }
            Platform::Android => {
                let serial = dev.serial.clone().ok_or_else(|| {
                    otto_core::Error::Conflict("Android device has no active ADB serial".into())
                })?;
                Ok(BootedTarget::Android { dev, serial })
            }
        }
    }

    async fn require_booted_ios(&self, raw_id: &str, msg: &str) -> otto_core::Result<String> {
        match self.require_booted_target(raw_id).await? {
            BootedTarget::Ios { udid, .. } => Ok(udid),
            BootedTarget::Android { .. } => Err(otto_core::Error::Invalid(msg.into())),
        }
    }

    async fn require_booted_android(&self, raw_id: &str, msg: &str) -> otto_core::Result<String> {
        match self.require_booted_target(raw_id).await? {
            BootedTarget::Android { serial, .. } => Ok(serial),
            BootedTarget::Ios { .. } => Err(otto_core::Error::Invalid(msg.into())),
        }
    }
}

fn find_matching_device<'a>(devices: &'a [SimDevice], id: &DeviceId) -> Option<&'a SimDevice> {
    let canonical = id.as_canonical();
    if let Some(d) = devices.iter().find(|d| d.id == canonical) {
        return Some(d);
    }
    if let DeviceId::AndroidSerial(serial) = id {
        return devices
            .iter()
            .find(|d| d.serial.as_deref() == Some(serial.as_str()));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::fake::{ok_out, FakeCommandRunner, FakeHostProbe};

    fn fake_png_bytes(w: u32, h: u32) -> Vec<u8> {
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&w.to_be_bytes());
        png.extend_from_slice(&h.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0]);
        png
    }

    fn solid_png_bytes(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let mut buf = Vec::with_capacity((w as usize) * (h as usize) * 4);
        for _ in 0..(w as usize) * (h as usize) {
            buf.extend_from_slice(&rgba);
        }
        crate::evidence::encode_png_rgba(w, h, &buf).unwrap()
    }

    fn setup_ios_service_with_screenshot(
        screenshot_bytes: Vec<u8>,
    ) -> (Arc<FakeCommandRunner>, SimulatorsService) {
        let runner = Arc::new(FakeCommandRunner::new());
        let probe = Arc::new(FakeHostProbe::new());
        probe.add_path("/Applications/Xcode.app");
        probe.add_which("xcrun", "/usr/bin/xcrun");
        probe.add_which("idb", "/opt/homebrew/bin/idb");
        runner.on_exact(
            "xcode-select",
            &["-p"],
            ok_out(b"/Applications/Xcode.app/Contents/Developer\n"),
        );
        runner.on_exact("xcodebuild", &["-version"], ok_out(b"Xcode 16.2\n"));
        runner.on_exact(
            "xcrun",
            &["simctl", "list", "runtimes", "-j"],
            ok_out(
                br#"{"runtimes":[{"identifier":"com.apple.CoreSimulator.SimRuntime.iOS-18-2","name":"iOS 18.2","isAvailable":true}]}"#,
            ),
        );
        runner.on_exact(
            "xcrun",
            &["simctl", "list", "devices", "-j"],
            ok_out(
                br#"{"devices":{"com.apple.CoreSimulator.SimRuntime.iOS-18-2":[{"udid":"IOS-1","name":"iPhone 16 Pro","state":"Booted","isAvailable":true}]}}"#,
            ),
        );
        runner.on_exact(
            "xcrun",
            &["simctl", "list", "-j"],
            ok_out(
                br#"{"runtimes":[{"identifier":"com.apple.CoreSimulator.SimRuntime.iOS-18-2","name":"iOS 18.2","version":"18.2","isAvailable":true}],"devicetypes":[],"devices":{"com.apple.CoreSimulator.SimRuntime.iOS-18-2":[{"udid":"IOS-1","name":"iPhone 16 Pro","state":"Booted","isAvailable":true,"deviceTypeIdentifier":"com.apple.CoreSimulator.SimDeviceType.iPhone-16-Pro"}]}}"#,
            ),
        );
        runner.on(move |spec| {
            if spec.program.ends_with("xcrun")
                && spec.args.len() == 6
                && spec.args[0] == "simctl"
                && spec.args[1] == "io"
                && spec.args[2] == "IOS-1"
                && spec.args[3] == "screenshot"
            {
                std::fs::write(&spec.args[5], &screenshot_bytes).unwrap();
                Some(ok_out(b""))
            } else {
                None
            }
        });
        let svc = SimulatorsService::with_deps(runner.clone(), probe);
        (runner, svc)
    }

    fn setup_ios_service(w: u32, h: u32) -> (Arc<FakeCommandRunner>, SimulatorsService) {
        setup_ios_service_with_screenshot(fake_png_bytes(w, h))
    }

    #[tokio::test]
    async fn tracks_ios_orientation_across_set_orientation_screenshots_and_send_input() {
        let (runner, svc) = setup_ios_service(2556, 1179);
        runner.on(|spec| {
            if spec.program == "osascript" {
                Some(ok_out(b""))
            } else {
                None
            }
        });
        // iPhone 16 Pro portrait screen is 393x852 → landscape is 852x393.
        // Normalized (0.5, 0.25) in landscape => (426, 98).
        runner.on_exact(
            "idb",
            &["ui", "tap", "--udid", "IOS-1", "426", "98"],
            ok_out(b""),
        );

        svc.set_orientation("ios:IOS-1", Orientation::Landscape)
            .await
            .unwrap();
        let dev = svc.get_device("ios:IOS-1").await.unwrap();
        assert_eq!(dev.orientation, Orientation::Landscape);

        svc.send_input(
            "ios:IOS-1",
            &InputAction::Tap {
                x: 0.5,
                y: 0.25,
                normalized: true,
            },
        )
        .await
        .unwrap();

        // Also verify landscape screenshot dimensions update tracked orientation from scratch.
        let (runner2, svc2) = setup_ios_service(2556, 1179);
        runner2.on_exact(
            "idb",
            &["ui", "tap", "--udid", "IOS-1", "426", "98"],
            ok_out(b""),
        );
        svc2.screenshot("ios:IOS-1", ScreenshotFormat::Png)
            .await
            .unwrap();
        let dev2 = svc2.get_device("ios:IOS-1").await.unwrap();
        assert_eq!(dev2.orientation, Orientation::Landscape);
        svc2.send_input(
            "ios:IOS-1",
            &InputAction::Tap {
                x: 0.5,
                y: 0.25,
                normalized: true,
            },
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn ten_frames_use_cached_target_without_per_frame_device_reenumeration() {
        let (runner, svc) = setup_ios_service(1179, 2556);
        let target = svc.resolve_booted_target("ios:IOS-1").await.unwrap();
        runner.clear_recorded();

        for _ in 0..10 {
            svc.screenshot_target(&target, ScreenshotFormat::Png)
                .await
                .unwrap();
        }

        let recorded = runner.recorded();
        let screenshot_calls = recorded
            .iter()
            .filter(|(_, args)| args.get(1).map(String::as_str) == Some("io"))
            .count();
        let list_calls = recorded
            .iter()
            .filter(|(_, args)| args.get(1).map(String::as_str) == Some("list"))
            .count();
        assert_eq!(screenshot_calls, 10);
        assert_eq!(
            list_calls, 0,
            "10 screencast frames must not re-enumerate devices per frame"
        );
    }

    #[tokio::test]
    async fn perf_guard_single_wave_discovery_seeds_devices_and_catalog() {
        let (runner, svc) = setup_ios_service(1179, 2556);
        assert_eq!(DISCOVERY_CACHE_TTL, Duration::from_secs(120));
        assert_eq!(CATALOG_CACHE_TTL, Duration::from_secs(120));

        // Cold list_devices: 1 single `simctl list -j` (vs 3 before: runtimes, devices, list).
        let resp = svc
            .list_devices(Some(Platform::Ios), None, false)
            .await
            .unwrap();
        assert_eq!(resp.devices.len(), 1);
        let simctl_calls = runner
            .recorded()
            .iter()
            .filter(|(_, args)| args.first().map(String::as_str) == Some("simctl"))
            .count();
        assert_eq!(
            simctl_calls, 1,
            "cold list_devices must spawn simctl list -j exactly once"
        );

        // Warm list_devices + catalog() hit seeded caches with 0 spawns!
        runner.clear_recorded();
        let warm = svc
            .list_devices(Some(Platform::Ios), None, false)
            .await
            .unwrap();
        assert_eq!(warm.devices.len(), 1);
        let cat = svc.catalog(Some(Platform::Ios)).await.unwrap();
        assert_eq!(cat.ios_runtimes.len(), 1);
        let cat2 = svc.catalog(Some(Platform::Ios)).await.unwrap();
        assert_eq!(cat2.ios_runtimes.len(), 1);
        assert!(
            runner.recorded().is_empty(),
            "warm list_devices + catalog must spawn 0 subprocesses, got {:?}",
            runner.recorded()
        );

        // Explicit refresh=true spawns 1 single simctl list -j (still seeded, not doubled).
        let refreshed = svc
            .list_devices(Some(Platform::Ios), None, true)
            .await
            .unwrap();
        assert_eq!(refreshed.devices.len(), 1);
        let refresh_simctl = runner
            .recorded()
            .iter()
            .filter(|(_, args)| args.first().map(String::as_str) == Some("simctl"))
            .count();
        assert_eq!(refresh_simctl, 1);
    }

    #[tokio::test]
    async fn captures_repeatable_evidence_with_sha256_viewport_and_masked_url() {
        let raw_png = solid_png_bytes(400, 400, [200, 120, 60, 255]);
        let (runner, svc) = setup_ios_service_with_screenshot(raw_png.clone());
        runner.on(|spec| {
            if spec.program.ends_with("xcrun")
                && spec.args.len() >= 4
                && spec.args[0] == "simctl"
                && spec.args[1] == "openurl"
            {
                Some(ok_out(b""))
            } else {
                None
            }
        });

        let ev = svc
            .capture_evidence(
                "ios:IOS-1",
                &SimEvidenceCaptureReq {
                    fixture_id: Some("sign-in".into()),
                    fixture_version: Some("1.0".into()),
                    url: Some("myapp://signin?token=super-secret-jwt&tab=login".into()),
                    auto_forward_localhost: Some(true),
                    format: ScreenshotFormat::Png,
                    include_image_b64: true,
                    app_version: Some("2.4.1".into()),
                    locale: Some("en-US".into()),
                    deterministic_seed: Some(42),
                    masked_regions: vec![crate::evidence::SimMaskRegion {
                        x: 20,
                        y: 300,
                        width: 350,
                        height: 48,
                        label: "password-input".into(),
                        reason: "PII credential field".into(),
                    }],
                },
            )
            .await
            .unwrap();

        assert_eq!(ev.surface, "simulator");
        assert_eq!(ev.device_profile.name, "iPhone 16 Pro");
        assert_eq!(ev.viewport.width, 400);
        assert_eq!(ev.viewport.height, 400);
        assert_eq!(ev.image_sha256.len(), 64);
        assert_ne!(
            ev.image_sha256,
            sha256_hex(&raw_png),
            "masked screenshot SHA-256 must differ from raw unmasked screenshot digest"
        );
        let b64 = ev.image_b64.as_deref().expect("image_b64 requested");
        use base64::Engine;
        let masked_bytes = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap();
        assert_eq!(ev.image_sha256, sha256_hex(&masked_bytes));
        assert_eq!(ev.image_bytes_len, masked_bytes.len() as u64);

        let decoded = crate::evidence::decode_png_rgba(&masked_bytes).unwrap();
        assert_eq!(decoded.width, 400);
        assert_eq!(decoded.height, 400);
        let pixel = |x: u32, y: u32| -> [u8; 4] {
            let idx = ((y * decoded.width + x) * 4) as usize;
            [
                decoded.rgba[idx],
                decoded.rgba[idx + 1],
                decoded.rgba[idx + 2],
                decoded.rgba[idx + 3],
            ]
        };
        // Pixels inside the masked rectangle (20..370, 300..348) must be opaque black.
        assert_eq!(pixel(20, 300), [0, 0, 0, 255]);
        assert_eq!(pixel(180, 324), [0, 0, 0, 255]);
        assert_eq!(pixel(369, 347), [0, 0, 0, 255]);
        // Pixels outside the masked rectangle must remain untouched.
        assert_eq!(pixel(0, 0), [200, 120, 60, 255]);
        assert_eq!(pixel(19, 300), [200, 120, 60, 255]);
        assert_eq!(pixel(370, 300), [200, 120, 60, 255]);
        assert_eq!(pixel(180, 299), [200, 120, 60, 255]);
        assert_eq!(pixel(180, 348), [200, 120, 60, 255]);
        assert_eq!(pixel(399, 399), [200, 120, 60, 255]);

        assert!(ev.masked);
        assert!(!ev.url.as_deref().unwrap().contains("super-secret-jwt"));
        assert!(ev.url.as_deref().unwrap().contains("tab=login"));
        assert_eq!(ev.redactions.len(), 2);
        assert!(ev.redactions.iter().any(|r| r.field == "url.query.token"));
        assert!(ev
            .redactions
            .iter()
            .any(|r| r.field == "image.region.password-input" && r.mask_kind == "pixel_region"));
        assert_eq!(ev.reproducibility.deterministic_seed, Some(42));
    }

    #[tokio::test]
    async fn capture_evidence_fails_closed_when_masking_non_png_screenshot() {
        let (_runner, svc) =
            setup_ios_service_with_screenshot(b"\xFF\xD8\xFF\xE0not-a-valid-png".to_vec());
        let mask_region = crate::evidence::SimMaskRegion {
            x: 0,
            y: 0,
            width: 32,
            height: 32,
            label: "secret".into(),
            reason: "PII".into(),
        };

        let png_err = svc
            .capture_evidence(
                "ios:IOS-1",
                &SimEvidenceCaptureReq {
                    format: ScreenshotFormat::Png,
                    masked_regions: vec![mask_region.clone()],
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(
            matches!(png_err, otto_core::Error::Invalid(_)),
            "expected Invalid error on non-PNG bytes, got {png_err:?}"
        );

        let jpeg_err = svc
            .capture_evidence(
                "ios:IOS-1",
                &SimEvidenceCaptureReq {
                    format: ScreenshotFormat::Jpeg,
                    masked_regions: vec![mask_region],
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(
            matches!(jpeg_err, otto_core::Error::Invalid(_)),
            "expected Invalid error when masking JPEG format, got {jpeg_err:?}"
        );
    }

    #[tokio::test]
    async fn replays_signin_fixture_masking_secrets_and_labeling_unsupported_interactions() {
        let (runner, svc) = setup_ios_service(1179, 2556);
        runner.on(|spec| {
            if spec.program.ends_with("xcrun")
                && spec.args.len() >= 4
                && spec.args[0] == "simctl"
                && spec.args[1] == "openurl"
            {
                return Some(ok_out(b""));
            }
            if spec.program.ends_with("idb") {
                return Some(ok_out(b""));
            }
            None
        });

        let result = svc
            .replay_fixture(
                "ios:IOS-1",
                &SimReplayFixtureReq {
                    fixture_id: "sign-in".into(),
                    fixture_version: Some("1.0".into()),
                    app_version: Some("2.4.1".into()),
                    locale: Some("en-US".into()),
                    deterministic_seed: Some(7),
                    format: ScreenshotFormat::Png,
                    masked_regions: vec![],
                    steps: vec![
                        crate::evidence::SimReplayStepReq {
                            name: "open-signin".into(),
                            kind: SimReplayStepKind::OpenUrl {
                                url: "myapp://signin?session=raw-session-123".into(),
                                auto_forward_localhost: Some(true),
                            },
                            expected_state: Some("url_opened".into()),
                            capture_screenshot: false,
                        },
                        crate::evidence::SimReplayStepReq {
                            name: "enter-password".into(),
                            kind: SimReplayStepKind::InputText {
                                field: "password".into(),
                                text: "TopSecretPassword!".into(),
                                sensitive: true,
                            },
                            expected_state: Some("text_entered".into()),
                            capture_screenshot: true,
                        },
                        crate::evidence::SimReplayStepReq {
                            name: "hover-help-tooltip".into(),
                            kind: SimReplayStepKind::Hover {
                                selector: Some("#help-icon".into()),
                            },
                            expected_state: Some("tooltip_visible".into()),
                            capture_screenshot: true,
                        },
                        crate::evidence::SimReplayStepReq {
                            name: "verify-final-screen".into(),
                            kind: SimReplayStepKind::CaptureScreen {
                                expected_sha256: Some("expected-browser-hash".into()),
                            },
                            expected_state: Some("dashboard_loaded".into()),
                            capture_screenshot: true,
                        },
                    ],
                },
            )
            .await
            .unwrap();

        assert_eq!(result.surface, "simulator");
        assert!(result.masked);
        assert_eq!(result.steps.len(), 4);
        // Step 0: URL session parameter masked.
        assert_eq!(result.steps[0].status, SimReplayStepStatus::Passed);
        assert!(!result.steps[0].inputs["url"].contains("raw-session-123"));
        // Step 1: password masked and screenshot digest captured.
        assert_eq!(result.steps[1].status, SimReplayStepStatus::Passed);
        assert_eq!(result.steps[1].inputs["password"], "[MASKED]");
        assert!(result.steps[1].screenshot_sha256.is_some());
        // Step 2: desktop hover explicitly labeled unsupported and pinned as first divergent step.
        assert_eq!(result.steps[2].status, SimReplayStepStatus::Unsupported);
        assert_eq!(
            result.steps[2].unsupported_label.as_deref(),
            Some("unsupported_interaction:hover")
        );
        assert_eq!(result.first_divergent_step_index, Some(2));
        assert_eq!(result.unsupported_count, 1);
        // Step 3: screen hash mismatch captured as diverged with real SHA-256 & viewport.
        assert_eq!(result.steps[3].status, SimReplayStepStatus::Diverged);
        assert_eq!(result.steps[3].viewport.width, 1179);
        assert_eq!(result.steps[3].viewport.height, 2556);
    }

    #[tokio::test]
    async fn replay_fixture_flags_unverified_dispatch_expectations_and_reports_first_real_divergence(
    ) {
        let screen_png = solid_png_bytes(64, 64, [40, 180, 90, 255]);
        let screen_sha = sha256_hex(&screen_png);
        let mask_regions = vec![crate::evidence::SimMaskRegion {
            x: 8,
            y: 12,
            width: 32,
            height: 16,
            label: "password-field".into(),
            reason: "PII credential input".into(),
        }];
        let masked_screen_png = mask_png_regions(&screen_png, &mask_regions).unwrap();
        let masked_screen_sha = sha256_hex(&masked_screen_png);
        assert_ne!(masked_screen_sha, screen_sha);
        let (runner, svc) = setup_ios_service_with_screenshot(screen_png);
        runner.on(|spec| {
            if spec.program.ends_with("xcrun")
                && spec.args.len() >= 4
                && spec.args[0] == "simctl"
                && spec.args[1] == "openurl"
            {
                return Some(ok_out(b""));
            }
            if spec.program.ends_with("idb") {
                return Some(ok_out(b""));
            }
            None
        });

        // 1. Input dispatch steps declaring application-level `expected_state`
        //    must NEVER silently report `Passed` with a dispatch acknowledgement.
        let unverified = svc
            .replay_fixture(
                "ios:IOS-1",
                &SimReplayFixtureReq {
                    fixture_id: "sign-in-unverified".into(),
                    fixture_version: Some("1.0".into()),
                    app_version: Some("2.4.1".into()),
                    locale: Some("en-US".into()),
                    deterministic_seed: Some(11),
                    format: ScreenshotFormat::Png,
                    masked_regions: vec![],
                    steps: vec![
                        crate::evidence::SimReplayStepReq {
                            name: "open-signin-unverified".into(),
                            kind: SimReplayStepKind::OpenUrl {
                                url: "myapp://signin".into(),
                                auto_forward_localhost: Some(true),
                            },
                            expected_state: Some("signin_form_rendered".into()),
                            capture_screenshot: false,
                        },
                        crate::evidence::SimReplayStepReq {
                            name: "tap-submit-unverified".into(),
                            kind: SimReplayStepKind::Tap {
                                x: 0.5,
                                y: 0.75,
                                normalized: true,
                            },
                            expected_state: Some("dashboard_loaded".into()),
                            capture_screenshot: false,
                        },
                        crate::evidence::SimReplayStepReq {
                            name: "swipe-unverified".into(),
                            kind: SimReplayStepKind::Swipe {
                                x1: 0.5,
                                y1: 0.8,
                                x2: 0.5,
                                y2: 0.2,
                                duration_ms: Some(250),
                                normalized: true,
                            },
                            expected_state: Some("feed_scrolled".into()),
                            capture_screenshot: false,
                        },
                        crate::evidence::SimReplayStepReq {
                            name: "input-unverified".into(),
                            kind: SimReplayStepKind::InputText {
                                field: "email".into(),
                                text: "qa@example.com".into(),
                                sensitive: false,
                            },
                            expected_state: Some("email_validated".into()),
                            capture_screenshot: false,
                        },
                        crate::evidence::SimReplayStepReq {
                            name: "key-unverified".into(),
                            kind: SimReplayStepKind::KeyEvent { key: "HOME".into() },
                            expected_state: Some("home_screen_loaded".into()),
                            capture_screenshot: false,
                        },
                    ],
                },
            )
            .await
            .unwrap();

        assert_eq!(unverified.unsupported_count, 5);
        assert_eq!(unverified.first_divergent_step_index, Some(0));
        for step in &unverified.steps {
            assert_eq!(
                step.status,
                SimReplayStepStatus::Unsupported,
                "step '{}' must be Unsupported, not Passed",
                step.name
            );
            assert_eq!(
                step.unsupported_label.as_deref(),
                Some("unsupported_outcome_check")
            );
            let reason = step
                .unsupported_reason
                .as_deref()
                .expect("unsupported_reason must explain why outcome is unverified");
            assert!(
                reason.contains(step.expected_state.as_deref().unwrap()),
                "reason '{reason}' should reference expected_state"
            );
        }

        // 2. Same sign-in fixture with a PASSING vs FAILING screen assertion:
        //    passing run succeeds cleanly and emits `actual_state == expected_state`
        //    while retaining the image digest in `screenshot_sha256`; failing run
        //    pinpoints the exact first divergence.
        let build_signin_req =
            |expected_sha: Option<String>, regions: Vec<crate::evidence::SimMaskRegion>| {
                SimReplayFixtureReq {
                    fixture_id: "sign-in-assertion".into(),
                    fixture_version: Some("1.0".into()),
                    app_version: Some("2.4.1".into()),
                    locale: Some("en-US".into()),
                    deterministic_seed: Some(11),
                    format: ScreenshotFormat::Png,
                    masked_regions: regions,
                    steps: vec![
                        crate::evidence::SimReplayStepReq {
                            name: "open-signin".into(),
                            kind: SimReplayStepKind::OpenUrl {
                                url: "myapp://signin".into(),
                                auto_forward_localhost: Some(true),
                            },
                            expected_state: Some("url_opened".into()),
                            capture_screenshot: false,
                        },
                        crate::evidence::SimReplayStepReq {
                            name: "enter-email".into(),
                            kind: SimReplayStepKind::InputText {
                                field: "email".into(),
                                text: "qa@example.com".into(),
                                sensitive: false,
                            },
                            expected_state: Some("text_entered".into()),
                            capture_screenshot: false,
                        },
                        crate::evidence::SimReplayStepReq {
                            name: "enter-password".into(),
                            kind: SimReplayStepKind::InputText {
                                field: "password".into(),
                                text: "hunter2-secret".into(),
                                sensitive: true,
                            },
                            expected_state: Some("text_entered".into()),
                            capture_screenshot: false,
                        },
                        crate::evidence::SimReplayStepReq {
                            name: "tap-submit".into(),
                            kind: SimReplayStepKind::Tap {
                                x: 0.5,
                                y: 0.75,
                                normalized: true,
                            },
                            expected_state: Some("tapped".into()),
                            capture_screenshot: false,
                        },
                        crate::evidence::SimReplayStepReq {
                            name: "assert-signin-screen".into(),
                            kind: SimReplayStepKind::CaptureScreen {
                                expected_sha256: expected_sha,
                            },
                            expected_state: Some("dashboard_loaded".into()),
                            capture_screenshot: true,
                        },
                    ],
                }
            };

        let passing = svc
            .replay_fixture(
                "ios:IOS-1",
                &build_signin_req(Some(screen_sha.clone()), vec![]),
            )
            .await
            .unwrap();
        assert_eq!(passing.first_divergent_step_index, None);
        assert_eq!(passing.unsupported_count, 0);
        assert!(passing
            .steps
            .iter()
            .all(|s| s.status == SimReplayStepStatus::Passed));
        assert_eq!(passing.steps[2].inputs["password"], "[MASKED]");
        assert_eq!(
            passing.steps[4].actual_state.as_deref(),
            Some("dashboard_loaded"),
            "verified screenshot assertion must align actual_state with expected_state"
        );
        assert_eq!(
            passing.steps[4].screenshot_sha256.as_deref(),
            Some(screen_sha.as_str()),
            "verified screenshot digest must be retained separately in screenshot_sha256"
        );

        // Masked-evidence variant: pixel redaction changes digest and records redactions.
        let passing_masked = svc
            .replay_fixture(
                "ios:IOS-1",
                &build_signin_req(Some(masked_screen_sha.clone()), mask_regions.clone()),
            )
            .await
            .unwrap();
        assert_eq!(passing_masked.first_divergent_step_index, None);
        assert!(passing_masked.masked);
        assert_eq!(passing_masked.steps[4].status, SimReplayStepStatus::Passed);
        assert_eq!(
            passing_masked.steps[4].actual_state.as_deref(),
            Some("dashboard_loaded")
        );
        assert_eq!(
            passing_masked.steps[4].screenshot_sha256.as_deref(),
            Some(masked_screen_sha.as_str())
        );
        assert!(passing_masked
            .redactions
            .iter()
            .any(|r| r.mask_kind == "pixel_region" && r.field.contains("password-field")));

        // Unverified screenshot capture (no expected_sha256) must NOT claim expected_state.
        let unverified_capture = svc
            .replay_fixture("ios:IOS-1", &build_signin_req(None, vec![]))
            .await
            .unwrap();
        assert_eq!(
            unverified_capture.steps[4].actual_state.as_deref(),
            Some(format!("screen_captured:{screen_sha}").as_str())
        );

        let failing = svc
            .replay_fixture(
                "ios:IOS-1",
                &build_signin_req(
                    Some("0000000000000000000000000000000000000000000000000000000000000000".into()),
                    mask_regions,
                ),
            )
            .await
            .unwrap();
        assert_eq!(failing.unsupported_count, 0);
        assert_eq!(failing.first_divergent_step_index, Some(4));
        assert!(failing.steps[..4]
            .iter()
            .all(|s| s.status == SimReplayStepStatus::Passed));
        assert_eq!(failing.steps[4].status, SimReplayStepStatus::Diverged);
        assert_eq!(
            failing.steps[4].actual_state.as_deref(),
            Some(format!("screen_sha_mismatch:{masked_screen_sha}").as_str())
        );
        assert_eq!(
            failing.steps[4].screenshot_sha256.as_deref(),
            Some(masked_screen_sha.as_str())
        );
    }
}
