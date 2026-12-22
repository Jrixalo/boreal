// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! Live strictly read-only integration tests against Fedora Linux 45.
//!
//! IMPORTANT: Zero system mutations! No package install/remove/upgrade, no repo edits,
//! no override writes outside `TempDir`, and no coexistence changes.

use crate::circuit::{CircuitBreaker, CircuitConfig, CircuitState};
use crate::coexistence::CoexistenceManager;
use crate::devtools::DevToolsBackend;
use crate::dnf5::{Dnf5Backend, OpenSessionOptions, RpmListOptions};
use crate::flatpak::FlatpakBackend;
use crate::fwupd::FwupdBackend;
use crate::host::HostProbe;
use crate::traits::{CatalogBackend, DevToolBackend, FirmwareBackend, TransactionBackend};
use crate::updates::TwoLaneClassifier;
use boreal_core::{HostMode, SystemSnapshotSupport, UpdateLane};
use std::time::{Duration, Instant};

#[tokio::test]
async fn live_f45_host_probe_detects_mutable_fedora_45_and_split_boot() {
    let t0 = Instant::now();
    let profile = HostProbe::detect().await;
    let elapsed = t0.elapsed();

    eprintln!(
        "[live] HostProbe::detect in {:?}: mode={:?}, os={} {}, variant={}, arch={}, desktop={}, wayland={}, dnf5daemon={}, flatpak={}, fwupd={}, snapshot={:?}",
        elapsed,
        profile.mode,
        profile.os_name,
        profile.version_id,
        profile.variant_id,
        profile.arch,
        profile.desktop,
        profile.is_wayland,
        profile.has_dnf5daemon,
        profile.has_flatpak,
        profile.has_fwupd,
        profile.snapshot_support
    );

    assert_eq!(profile.mode, HostMode::MutableFedora);
    assert_eq!(profile.version_id, "45");
    assert!(profile.has_dnf5daemon);
    assert!(profile.has_flatpak);
    assert!(profile.has_fwupd);
    assert!(matches!(
        profile.snapshot_support,
        SystemSnapshotSupport::UnsafeSplitBoot {
            ref root_fstype,
            ref boot_fstype,
            ..
        } if root_fstype == "btrfs" && boot_fstype == "ext4"
    ));
}

#[tokio::test]
async fn live_f45_dnf5_readonly_queries_and_list_fd_ripgrep() {
    let backend = Dnf5Backend::new();

    // 1. 3-path filesystem scanner + Fedora GPG keyring (/usr/share/pki/rpm-gpg/)
    let fs_repos = Dnf5Backend::scan_repo_files();
    let keyring = Dnf5Backend::scan_gpg_keyrings();
    eprintln!(
        "[live] DNF5 3-path repo scan: {} repos; GPG keyring primary={} ({} keys), fallback={} ({} keys)",
        fs_repos.len(),
        keyring.primary_dir.display(),
        keyring.fedora_keys.len(),
        keyring.fallback_dir.display(),
        keyring.local_keys.len()
    );
    assert!(!fs_repos.is_empty());
    assert!(keyring.primary_exists);
    assert!(!keyring.fedora_keys.is_empty());

    // 2. Live D-Bus list_repos
    let t_repos = Instant::now();
    let repos = backend.list_repos().await.expect("list_repos failed");
    let enabled_repos = repos.iter().filter(|r| r.enabled).count();
    eprintln!(
        "[live] DNF5 list_repos in {:?}: {} total ({} enabled)",
        t_repos.elapsed(),
        repos.len(),
        enabled_repos
    );
    assert!(repos.iter().any(|r| r.id == "fedora" && r.enabled));

    // 3. Live Introspect() for Offline.clean* signature
    let clean_sig = backend
        .probe_offline_clean_signature()
        .await
        .expect("probe_offline_clean_signature failed");
    eprintln!("[live] DNF5 live Offline.clean* Introspect signature: {clean_sig:?}");

    // 4. Live Offline.get_status
    let offline = backend
        .offline_status()
        .await
        .expect("offline_status failed");
    eprintln!(
        "[live] DNF5 offline_status: pending={}, status={:?}",
        offline.pending, offline.status
    );

    // 5. Live History.list(5)
    let t_hist = Instant::now();
    let history = backend
        .list_history(5)
        .await
        .expect("list_history(5) failed");
    eprintln!(
        "[live] DNF5 list_history(5) in {:?}: {} transactions (latest id={:?})",
        t_hist.elapsed(),
        history.len(),
        history.first().map(|h| h.id)
    );
    assert!(!history.is_empty());

    // 6. Live Advisory.list (available + installed) & comps.Group.list
    let t_adv = Instant::now();
    let advisories = backend
        .list_advisories_filtered("available")
        .await
        .expect("list_advisories(available) failed");
    let installed_advisories = backend
        .list_advisories_filtered("installed")
        .await
        .expect("list_advisories(installed) failed");
    eprintln!(
        "[live] DNF5 list_advisories in {:?}: {} available, {} installed (sample={:?})",
        t_adv.elapsed(),
        advisories.len(),
        installed_advisories.len(),
        installed_advisories.first().map(|a| &a.advisory_id)
    );

    let t_grp = Instant::now();
    let groups = backend.list_groups().await.expect("list_groups failed");
    eprintln!(
        "[live] DNF5 comps.Group.list in {:?}: {} groups",
        t_grp.elapsed(),
        groups.len()
    );
    assert!(!groups.is_empty());

    // 6b. Read-only Goal.resolve dry-run planning (NEVER executes do_transaction!)
    let t_plan = Instant::now();
    let plan_res = backend
        .plan_goal(&crate::traits::TxRequest::install(vec!["sl".to_string()]))
        .await;
    match &plan_res {
        Ok(plan) => eprintln!(
            "[live] DNF5 plan_goal(sl) in {:?}: {} deltas, download={} bytes, net_install={} bytes",
            t_plan.elapsed(),
            plan.deltas.len(),
            plan.total_download_bytes,
            plan.net_install_bytes
        ),
        Err(fail) => eprintln!(
            "[live] DNF5 plan_goal(sl) returned PlanFailure in {:?}: {:?}",
            t_plan.elapsed(),
            fail.remediation
        ),
    }
    assert!(
        plan_res.is_ok(),
        "read-only Goal.resolve for `sl` should succeed on F45"
    );

    // 7. Non-destructive fcntl(F_GETLK) lock probe
    let locks = backend.check_locks();
    eprintln!(
        "[live] DNF5 check_locks: {} active lock holder(s)",
        locks.len()
    );

    // 8. Unprivileged `dnf5 needs-restarting --json`
    let t_nr = Instant::now();
    let nr = backend
        .needs_restarting()
        .await
        .expect("needs_restarting failed");
    eprintln!(
        "[live] DNF5 needs_restarting in {:?}: reboot_required={}, exit_code={}, pkgs={}, services={}",
        t_nr.elapsed(),
        nr.reboot_required,
        nr.exit_code,
        nr.packages.len(),
        nr.services.len()
    );
    assert!(nr.exit_code == 0 || nr.exit_code == 1);

    // 9. Live Rpm.list_fd streaming (verifying ripgrep -> /usr/bin/rg AND clean close_session!)
    let t_fd = Instant::now();
    let mut opts = RpmListOptions {
        scope: "all".to_string(),
        patterns: vec!["ripgrep".to_string(), "bash".to_string()],
        with_src: false,
        latest_limit: Some(1),
        ..RpmListOptions::default()
    };
    opts.package_attrs.retain(|a| a != "changelogs");
    let streamed = backend
        .list_available_and_installed_stream(opts)
        .await
        .expect("Rpm.list_fd failed");
    eprintln!(
        "[live] DNF5 Rpm.list_fd(ripgrep,bash) in {:?}: {} records",
        t_fd.elapsed(),
        streamed.len()
    );
    assert!(
        streamed
            .iter()
            .any(|p| p.name == "ripgrep" && p.binary_paths.iter().any(|b| b == "/usr/bin/rg")),
        "expected ripgrep with /usr/bin/rg in streamed records: {streamed:?}"
    );
    assert!(
        streamed.iter().all(|p| p.arch != "src"),
        "with_src: false must exclude source RPMs"
    );

    // Verify explicit session guard open + close cleans up cleanly with 17-key allowlist config
    let mut cfg_opts = OpenSessionOptions::repos_metadata_only();
    cfg_opts.config.insert(
        crate::dnf5::SafeDnfConfigKey::InstallWeakDeps,
        "True".into(),
    );
    let conn = zbus::Connection::system().await.unwrap();
    let guard = crate::dnf5::DnfSessionGuard::open(&conn, cfg_opts)
        .await
        .expect("open_session with SafeDnfConfigKey failed");
    let closed = guard.close().await.expect("close_session failed");
    assert!(closed, "dnf5daemon close_session must return true");
}

#[tokio::test]
async fn live_f45_flatpak_readonly_remotes_installed_perms_orphans_and_cross_scope() {
    let backend = FlatpakBackend::new();

    let remotes = backend.list_repos().await.expect("list_remotes failed");
    let installed = backend
        .list_installed_refs(false)
        .expect("list_installed_refs failed");
    let orphans = backend
        .scan_orphaned_var_app()
        .expect("scan_orphaned_var_app failed");
    let cross_scope = backend
        .calculate_cross_scope_runtime_cost()
        .expect("calculate_cross_scope_runtime_cost failed");

    eprintln!(
        "[live] Flatpak: {} remotes, {} installed apps, {} orphaned ~/.var/app dirs, {} duplicated cross-scope runtimes ({} bytes wasted)",
        remotes.len(),
        installed.len(),
        orphans.len(),
        cross_scope.duplicates.len(),
        cross_scope.total_wasted_bytes
    );

    assert!(!remotes.is_empty());
    assert!(!installed.is_empty());

    // Inspect effective permissions of the first installed app
    let first_app = &installed[0];
    let perms = backend
        .get_effective_permissions(&first_app.app_id)
        .expect("get_effective_permissions failed");
    eprintln!(
        "[live] Flatpak perms for {}: confinement={:?}, entries={}, holes={:?}",
        perms.app_id,
        perms.confinement,
        perms.entries.len(),
        perms.confinement_holes
    );
    assert_eq!(perms.app_id, first_app.app_id);
}

#[tokio::test]
async fn live_f45_fwupd_devices_and_battery_gate() {
    let backend = FwupdBackend::new();
    let devices = backend
        .list_devices()
        .await
        .expect("fwupd list_devices failed");
    let gate = backend
        .battery_gate()
        .await
        .expect("fwupd battery_gate failed");

    eprintln!(
        "[live] fwupd: {} devices ({} updatable), battery_level={}, threshold={}, desktop_sentinel={}, on_battery={:?}, allowed={}, tpm2_luks={}",
        devices.len(),
        devices.iter().filter(|d| d.updatable).count(),
        gate.battery_level,
        gate.battery_threshold,
        gate.is_desktop_ac_sentinel,
        gate.on_battery,
        gate.allowed,
        gate.tpm2_luks_detected
    );
    assert!(!devices.is_empty());
}

#[tokio::test]
async fn live_f45_two_lane_coexistence_devtools_and_circuit() {
    // CoexistenceManager::inspect() strictly read-only
    let coex = CoexistenceManager::new().inspect();
    eprintln!(
        "[live] CoexistenceManager::inspect: /system-update={:?}, pk_risk={}, gs_unit={}, gs_masked={}, kde_notifier={}, krunner_disabled={}",
        coex.system_update_symlink,
        coex.packagekit_collision_risk,
        coex.gnome_software_unit_installed,
        coex.gnome_software_user_masked,
        coex.kde_discover_notifier_installed,
        coex.kde_krunner_appstream_disabled
    );
    assert!(coex.gnome_software_unit_installed);

    // TwoLaneClassifier with real offline status
    let dnf5 = Dnf5Backend::new();
    let offline = dnf5.offline_status().await.unwrap();
    let classifier = TwoLaneClassifier::new();
    let sample_rpm = crate::traits::UpdateItem {
        canonical_id: "rpm:ripgrep".to_string(),
        pkg_name: "ripgrep".to_string(),
        arch: "x86_64".to_string(),
        source_kind: boreal_core::SourceKind::Rpm,
        origin: "updates".to_string(),
        scope: boreal_core::InstallScope::System,
        installed_evr: Some("14.0-1".to_string()),
        available_evr: "14.1-1".to_string(),
        download_bytes: 1_500_000,
        install_bytes: 4_000_000,
        is_security: false,
        advisory_ids: Vec::new(),
        requires_reboot_hint: false,
        provides_shared_libs: false,
        summary: "ripgrep".to_string(),
        categories: Vec::new(),
    };
    let plan = classifier.classify(&[sample_rpm], offline.pending, false);
    if offline.pending {
        assert_eq!(plan.rpm_lane, Some(UpdateLane::Lane2OfflineReboot));
    } else {
        assert_eq!(plan.rpm_lane, Some(UpdateLane::Lane1Live));
    }

    // CircuitBreaker sanity
    let cb = CircuitBreaker::new("live-test", CircuitConfig::default());
    assert!(matches!(cb.state(), CircuitState::Closed { .. }));
    cb.record_failure("test");
    assert!(matches!(
        cb.state(),
        CircuitState::Closed {
            consecutive_failures: 1
        }
    ));
    let _ = Duration::from_secs(1);

    // DevTools & AppImage FUSE runtime probe
    let devtools = DevToolsBackend::new();
    let envs = devtools.list_environments().await.unwrap();
    let fuse = crate::appimage::LocalAppImageBackend::probe_fuse_runtime();
    eprintln!(
        "[live] DevTools envs={}, AppImage FUSE support={fuse:?}",
        envs.len()
    );
}
