use std::collections::BTreeMap;
use std::time::Instant;

use sysinfo::{CpuRefreshKind, Disks, MemoryRefreshKind, RefreshKind, System};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::error::HostErrorCode;
use crate::schema::{DiskInfo, HostReport, HostState, Platform, Scope, StatusOutput};
use crate::{BUILD_COMMIT, REVISION};

const NETWORK_OR_VIRTUAL_FS: &[&str] = &[
    "nfs",
    "nfs4",
    "cifs",
    "smb",
    "smbfs",
    "smb2",
    "smb3",
    "sshfs",
    "fuse.sshfs",
    "afpfs",
    "davfs",
    "webdav",
    "glusterfs",
    "ceph",
    "9p",
    "tmpfs",
    "devtmpfs",
    "squashfs",
    "proc",
    "sysfs",
    "cgroup",
    "cgroup2",
    "autofs",
    "ramfs",
    "overlay",
    "fuse.gvfsd-fuse",
    "fuse.portal",
];

fn current_platform() -> Option<Platform> {
    if cfg!(target_os = "windows") {
        Some(Platform::Windows)
    } else if cfg!(target_os = "linux") {
        Some(Platform::Linux)
    } else {
        None
    }
}

pub(crate) fn format_utc_now() -> Option<String> {
    let now = OffsetDateTime::now_utc();
    let truncated = now.replace_nanosecond(0).ok()?;
    truncated.format(&Rfc3339).ok()
}

fn is_excluded_fs(fs_type: &str) -> bool {
    let lower = fs_type.to_ascii_lowercase();
    NETWORK_OR_VIRTUAL_FS.iter().any(|&ex| lower == ex)
}

fn collect_fixed_disks() -> Vec<DiskInfo> {
    let disks = Disks::new_with_refreshed_list();
    // Deduplicate bind mounts sharing the same underlying device, then sort deterministically by mount point.
    let mut by_device: BTreeMap<String, (String, u64, u64)> = BTreeMap::new();

    for disk in disks.list() {
        if disk.is_removable() {
            continue;
        }
        let total = disk.total_space();
        if total == 0 {
            continue;
        }
        let fs = disk.file_system().to_string_lossy();
        if is_excluded_fs(&fs) {
            continue;
        }
        let mount = disk.mount_point().to_string_lossy().to_string();
        #[cfg(windows)]
        let key = mount.to_ascii_lowercase();
        #[cfg(not(windows))]
        let key = {
            let dev = disk.name().to_string_lossy().to_string();
            if dev.is_empty() { mount.clone() } else { dev }
        };
        let avail = disk.available_space().min(total);

        match by_device.get(&key) {
            Some((existing_mount, _, _)) if existing_mount.len() <= mount.len() => {}
            _ => {
                by_device.insert(key, (mount, total, avail));
            }
        }
    }

    let mut ordered: Vec<(String, u64, u64)> = by_device.into_values().collect();
    ordered.sort_by(|a, b| a.0.cmp(&b.0));

    ordered
        .into_iter()
        .enumerate()
        .map(|(idx, (_, total_bytes, available_bytes))| DiskInfo {
            id: format!("vol{}", idx + 1),
            total_bytes,
            available_bytes,
        })
        .collect()
}

/// Collects a single local `HostReport` using selective `sysinfo` refresh.
///
/// Samples CPU twice on the same `System` instance separated by
/// `sysinfo::MINIMUM_CPU_UPDATE_INTERVAL`.
pub async fn collect_local_report() -> HostReport {
    let started = Instant::now();

    let Some(platform) = current_platform() else {
        return HostReport::error(
            "local",
            started.elapsed().as_millis() as u64,
            HostErrorCode::CollectionFailed,
        );
    };

    let refresh = RefreshKind::nothing()
        .with_cpu(CpuRefreshKind::nothing().with_cpu_usage())
        .with_memory(MemoryRefreshKind::nothing().with_ram());

    let mut sys = System::new_with_specifics(refresh);
    let cpu_start = Instant::now();
    tokio::time::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL).await;
    sys.refresh_cpu_usage();
    let cpu_sample_ms = (cpu_start.elapsed().as_millis() as u64).max(1);

    let raw_cpu = sys.global_cpu_usage() as f64;
    let (cpu_usage_percent, cpu_sample_ms_opt) = if raw_cpu.is_finite() {
        let clamped = raw_cpu.clamp(0.0, 100.0);
        let rounded = (clamped * 10.0).round() / 10.0;
        (Some(rounded), Some(cpu_sample_ms))
    } else {
        (None, None)
    };

    let mem_total = sys.total_memory();
    let (memory_total_bytes, memory_available_bytes) = if mem_total > 0 {
        let mem_avail = sys.available_memory().min(mem_total);
        (Some(mem_total), Some(mem_avail))
    } else {
        (None, None)
    };

    let uptime_seconds = Some(System::uptime());
    let disks = Some(collect_fixed_disks());

    let Some(observed_at) = format_utc_now() else {
        return HostReport::error(
            "local",
            started.elapsed().as_millis() as u64,
            HostErrorCode::CollectionFailed,
        );
    };

    let any_missing = cpu_usage_percent.is_none()
        || cpu_sample_ms_opt.is_none()
        || memory_total_bytes.is_none()
        || memory_available_bytes.is_none()
        || uptime_seconds.is_none()
        || disks.is_none();

    let (state, error_code) = if any_missing {
        (HostState::Partial, Some(HostErrorCode::MetricUnavailable))
    } else {
        (HostState::Ok, None)
    };

    HostReport {
        failure_phase: None,
        id: "local".to_string(),
        elapsed_ms: started.elapsed().as_millis() as u64,
        state,
        platform: Some(platform),
        revision: Some(REVISION.to_string()),
        build_commit: Some(BUILD_COMMIT.to_string()),
        observed_at: Some(observed_at),
        cpu_usage_percent,
        cpu_sample_ms: cpu_sample_ms_opt,
        memory_total_bytes,
        memory_available_bytes,
        uptime_seconds,
        disks,
        error_code,
    }
}

/// Collects a full `StatusOutput` for `scope = "local"`.
pub async fn collect_local_snapshot() -> StatusOutput {
    let started = Instant::now();
    let report = collect_local_report().await;
    StatusOutput::new(
        Scope::Local,
        started.elapsed().as_millis() as u64,
        vec![report],
    )
}
