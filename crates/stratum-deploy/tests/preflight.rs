//! Preflight: one test per failure listed in GD17, plus GD18 and the five
//! GD19 warnings. Facts are injected; no test needs root or reads this host.

use std::path::Path;

use stratum_deploy::facts::Listener;
use stratum_deploy::preflight::{self, Artifact, Finding, ImageSource, Input, Profile, Severity};
use stratum_deploy::testing::{clean_account, FakeHost};

const EXTRAS: &str = "/srv/in/docker-rootless-extras-29.9.2.tgz";
const SLIRP: &str = "/srv/in/slirp4netns";

fn artifacts() -> (Artifact, Artifact) {
    (
        Artifact {
            path: EXTRAS.into(),
            sha256: "aa".repeat(32),
        },
        Artifact {
            path: SLIRP.into(),
            sha256: "bb".repeat(32),
        },
    )
}

fn overrides_for(profile: Profile) -> Vec<String> {
    match profile {
        Profile::PodsOnly => vec!["compose.pods-only.yml".to_owned()],
        _ => Vec::new(),
    }
}

fn findings(host: &FakeHost, profile: Profile, images: ImageSource) -> Vec<Finding> {
    findings_with(host, profile, images, &overrides_for(profile))
}

fn run_with_overrides(host: &FakeHost, overrides: &[String]) -> Vec<Finding> {
    run_with_overrides_in(host, Profile::PodsOnly, overrides)
}

fn run_with_overrides_in(host: &FakeHost, profile: Profile, overrides: &[String]) -> Vec<Finding> {
    findings_with(host, profile, ImageSource::Build, overrides)
}

fn findings_with(
    host: &FakeHost,
    profile: Profile,
    images: ImageSource,
    overrides: &[String],
) -> Vec<Finding> {
    let (extras, slirp) = artifacts();
    preflight::run(
        host,
        &Input {
            profile,
            images,
            node_port: 7470,
            gate_port: 7471,
            release_dir: Path::new("/opt/stratum-release"),
            node_overrides: overrides,
            state_dir: Path::new("/var/lib/stratum-host-state/forum"),
            node_user: "stratum-node",
            tenant_user: "stratum-jobs",
            tenant_home: Some(Path::new("/home/stratum-jobs")),
            extras: Some(&extras),
            slirp: Some(&slirp),
            extras_download: false,
            slirp_download: false,
        },
    )
}

fn full(host: &FakeHost) -> Vec<Finding> {
    findings(host, Profile::Full, ImageSource::Build)
}

/// The finding with `id`, which must be a failure that says what, why and a remedy.
fn fails(found: &[Finding], id: &str) -> Finding {
    let f = found
        .iter()
        .find(|f| f.id == id)
        .unwrap_or_else(|| panic!("no finding {id} in {found:#?}"));
    assert_eq!(f.severity, Severity::Fail, "{id}");
    assert!(
        !f.found.is_empty() && !f.why.is_empty() && !f.remedy.is_empty(),
        "{id} must say what, why and a remedy: {f:?}"
    );
    f.clone()
}

#[test]
fn a_healthy_host_has_no_findings() {
    assert_eq!(full(&FakeHost::healthy()), Vec::new());
}

#[test]
fn gd17_not_linux_with_systemd() {
    let h = FakeHost::healthy();
    h.with(|w| w.systemd = false);
    fails(&full(&h), "os");
}

#[test]
fn gd17_cgroups_not_v2() {
    let h = FakeHost::healthy();
    h.with(|w| w.cgroup_v2 = false);
    assert!(fails(&full(&h), "cgroup").remedy[0].contains("unified_cgroup_hierarchy"));
}

#[test]
fn gd17_an_architecture_with_no_build() {
    let h = FakeHost::healthy();
    h.with(|w| w.arch = "riscv64".into());
    let found = full(&h);
    assert!(fails(&found, "arch").found.contains("riscv64"));
    assert!(
        found.iter().all(|f| f.id != "extras-arch"),
        "no arch checks without a supported arch"
    );
}

#[test]
fn gd17_memory_below_the_profile_minimum() {
    let h = FakeHost::healthy();
    h.with(|w| w.memory = 2 * 1024 * 1024 * 1024);
    fails(&full(&h), "memory");
    // The same host is enough for the pods-only profile (a build still is not: GD18).
    h.with(|w| {
        w.texts.insert(
            "/opt/stratum-release/deploy/compose.pods-only.yml".into(),
            "services: {}\n".into(),
        );
    });
    assert_eq!(
        findings(&h, Profile::PodsOnly, ImageSource::Pull),
        Vec::new()
    );
}

#[test]
fn gd24_below_the_full_minimum_the_report_says_which_profile_fits_and_that_none_can_be_deployed_yet(
) {
    let h = FakeHost::healthy();
    h.with(|w| w.memory = 2 * 1024 * 1024 * 1024);
    let f = fails(&full(&h), "memory");
    let remedy = f.remedy.join(" ");
    // One message, and a true one: pods-only would fit the memory, but the
    // flow's only image source is a build that needs more, so it does not
    // tell the operator to run again with a profile the build check refuses.
    assert!(
        remedy.contains("pods-only profile")
            && remedy.contains("no jobs, applications, sessions or workspaces")
            && remedy.contains("cannot deploy it here yet")
            && !remedy.contains("--profile pods-only"),
        "{remedy}"
    );
    // Below the pods-only minimum too, nothing is offered, and it says so.
    h.with(|w| w.memory = 512 * 1024 * 1024);
    let none = fails(&full(&h), "memory");
    assert!(
        none.remedy.join(" ").contains("no profile fits"),
        "{none:?}"
    );
    // The pods-only profile on a host that meets it does not fail on memory.
    h.with(|w| w.memory = 2 * 1024 * 1024 * 1024);
    assert!(findings(&h, Profile::PodsOnly, ImageSource::Archive)
        .iter()
        .all(|f| f.id != "memory"));
}

#[test]
fn gd20_the_pods_only_profile_needs_the_overlay_named_and_the_full_profile_must_not_name_it() {
    let h = FakeHost::healthy();
    h.with(|w| {
        w.texts.insert(
            "/opt/stratum-release/deploy/compose.pods-only.yml".into(),
            "services: {}\n".into(),
        );
    });
    let run = |profile: Profile, overrides: &[&str]| {
        let (extras, slirp) = artifacts();
        let overrides: Vec<String> = overrides.iter().map(|o| (*o).to_owned()).collect();
        preflight::run(
            &h,
            &Input {
                profile,
                images: ImageSource::Build,
                node_port: 7470,
                gate_port: 7471,
                release_dir: Path::new("/opt/stratum-release"),
                node_overrides: &overrides,
                state_dir: Path::new("/var/lib/stratum-host-state/forum"),
                node_user: "stratum-node",
                tenant_user: "stratum-jobs",
                tenant_home: None,
                extras: Some(&extras),
                slirp: Some(&slirp),
                extras_download: false,
                slirp_download: false,
            },
        )
    };
    // Both directions of the mismatch.
    let missing = fails(&run(Profile::PodsOnly, &[]), "overlay-missing");
    assert!(missing.remedy[0].contains("STRATUM_NODE_OVERRIDES=compose.pods-only.yml"));
    assert!(
        fails(&run(Profile::PodsOnly, &["other.yml"]), "overlay-missing")
            .found
            .contains("compose.pods-only.yml")
    );
    let unexpected = fails(
        &run(Profile::Full, &["compose.pods-only.yml"]),
        "overlay-unexpected",
    );
    assert!(unexpected.remedy[0].contains("--profile pods-only"));
    // Agreement passes, by relative name or by the absolute path in the release.
    assert_eq!(
        run(Profile::PodsOnly, &["compose.pods-only.yml"]),
        Vec::new()
    );
    assert_eq!(
        run(
            Profile::PodsOnly,
            &["/opt/stratum-release/deploy/compose.pods-only.yml"]
        ),
        Vec::new()
    );
    assert!(run(Profile::Full, &["compose.egress.yml"])
        .iter()
        .all(|f| !f.id.starts_with("overlay")));
    // The pods-only profile creates no tenant account, so it needs no tenant
    // home; the full profile asks for one (tenant_home is None here).
    assert!(run(Profile::PodsOnly, &["compose.pods-only.yml"])
        .iter()
        .all(|f| !f.id.starts_with("tenant-home")));
    fails(&run(Profile::Full, &[]), "tenant-home-unset");
    // The overlay must be a file root can read.
    h.with(|w| {
        w.texts.remove(Path::new(
            "/opt/stratum-release/deploy/compose.pods-only.yml",
        ));
    });
    fails(
        &run(Profile::PodsOnly, &["compose.pods-only.yml"]),
        "overlay-unreadable",
    );
}

#[test]
fn gd20_overlays_known_to_conflict_with_pods_only_are_refused_by_name() {
    let h = FakeHost::healthy();
    h.with(|w| {
        w.texts.insert(
            "/opt/stratum-release/deploy/compose.pods-only.yml".into(),
            "services: {}\n".into(),
        );
    });
    let release = "/opt/stratum-release/deploy";
    for (name, why) in [
        ("compose.egress.yml", "STRATUM_EGRESS_SOCKET_DIR"),
        ("compose.federation.yml", "not supported with pods-only yet"),
    ] {
        // Both orders, by bare name and by the exact absolute path.
        for overrides in [
            vec!["compose.pods-only.yml".to_owned(), name.to_owned()],
            vec![name.to_owned(), "compose.pods-only.yml".to_owned()],
            vec![
                "compose.pods-only.yml".to_owned(),
                format!("{release}/{name}"),
            ],
        ] {
            let got = run_with_overrides(&h, &overrides);
            let f = fails(&got, "overlay-conflict");
            assert!(f.why.contains(why), "{name}: {f:?}");
            assert!(f.remedy.join(" ").contains(name), "{f:?}");
        }
    }
    // Other overlays are not refused here (S5 reads what they resolve to), and
    // the full profile may use these two.
    let fine = vec![
        "compose.pods-only.yml".to_owned(),
        "compose.memory.yml".to_owned(),
    ];
    assert_eq!(run_with_overrides(&h, &fine), Vec::new());
    let full_with_egress =
        run_with_overrides_in(&h, Profile::Full, &["compose.egress.yml".to_owned()]);
    assert!(full_with_egress.iter().all(|f| f.id != "overlay-conflict"));
}

#[test]
fn gd20_one_rule_names_an_overlay_for_the_flow_and_the_fake() {
    use stratum_deploy::preflight::names_overlay;
    let rel = std::path::Path::new("/opt/stratum-release");
    let named = |o: &str| names_overlay(&[o.to_owned()], rel, "compose.pods-only.yml");
    assert!(named("compose.pods-only.yml"));
    assert!(named("/opt/stratum-release/deploy/compose.pods-only.yml"));
    assert!(!named("/etc/stratum/compose.pods-only.yml"));
    assert!(!named("x/compose.pods-only.yml"));
}

#[test]
fn gd17_disk_below_the_profile_minimum() {
    let h = FakeHost::healthy();
    h.with(|w| w.disk = 1024 * 1024 * 1024);
    fails(&full(&h), "disk");
}

#[test]
fn gd17_docker_missing() {
    let h = FakeHost::healthy();
    h.with(|w| w.engine = None);
    fails(&full(&h), "docker-missing");
}

#[test]
fn gd17_docker_outside_the_tested_range() {
    let h = FakeHost::healthy();
    h.with(|w| w.engine = Some("24.0.7".into()));
    assert!(fails(&full(&h), "docker-version").found.contains("24.0.7"));
}

#[test]
fn gd17_extras_archive_missing() {
    let h = FakeHost::healthy();
    h.with(|w| {
        w.files.remove(Path::new(EXTRAS));
    });
    fails(&full(&h), "extras-missing");
}

#[test]
fn gd17_extras_archive_fails_its_checksum() {
    let h = FakeHost::healthy();
    h.with(|w| w.files.get_mut(Path::new(EXTRAS)).unwrap().0 = "dd".repeat(32));
    let f = fails(&full(&h), "extras-checksum");
    assert!(f.found.contains(&"dd".repeat(32)));
}

#[test]
fn gd17_extras_archive_built_for_another_architecture() {
    let h = FakeHost::healthy();
    h.with(|w| w.files.get_mut(Path::new(EXTRAS)).unwrap().1 = Some(183));
    fails(&full(&h), "extras-arch");
}

#[test]
fn gd17_slirp4netns_missing() {
    let h = FakeHost::healthy();
    h.with(|w| {
        w.files.remove(Path::new(SLIRP));
    });
    fails(&full(&h), "slirp-missing");
}

#[test]
fn gd17_slirp4netns_fails_its_checksum() {
    let h = FakeHost::healthy();
    h.with(|w| w.files.get_mut(Path::new(SLIRP)).unwrap().0 = "dd".repeat(32));
    fails(&full(&h), "slirp-checksum");
}

#[test]
fn gd17_slirp4netns_built_for_another_architecture() {
    let h = FakeHost::healthy();
    h.with(|w| w.files.get_mut(Path::new(SLIRP)).unwrap().1 = None);
    fails(&full(&h), "slirp-arch");
}

#[test]
fn gd17_a_loopback_port_of_the_instance_already_in_use() {
    let h = FakeHost::healthy();
    h.with(|w| {
        w.listeners.push(Listener {
            addr: "127.0.0.1".into(),
            port: 7471,
        });
    });
    let found = full(&h);
    assert!(fails(&found, "port-in-use").found.contains("7471"));
    assert!(found.iter().all(|f| f.id != "public-listener"));
}

#[test]
fn gd17_a_listener_on_a_non_loopback_address_at_the_instances_ports() {
    for addr in ["0.0.0.0", "::", "192.0.2.10"] {
        let h = FakeHost::healthy();
        h.with(|w| {
            w.listeners.push(Listener {
                addr: addr.into(),
                port: 7470,
            });
        });
        fails(&full(&h), "public-listener");
    }
}

#[test]
fn gd17_an_unsynchronised_clock() {
    let h = FakeHost::healthy();
    h.with(|w| w.clock = false);
    fails(&full(&h), "clock");
}

#[test]
fn gd17_failures_come_before_warnings() {
    let h = FakeHost::healthy();
    h.with(|w| {
        w.clock = false;
        let mut a = clean_account(900);
        a.shell = "/bin/bash".into();
        w.accounts.insert("stratum-node".into(), a);
    });
    let found = full(&h);
    assert_eq!(
        found.iter().map(|f| f.severity).collect::<Vec<_>>(),
        [Severity::Fail, Severity::Warn]
    );
}

#[test]
fn gd18_a_source_build_is_refused_below_the_build_minimum_and_the_remedy_is_honest() {
    let h = FakeHost::healthy();
    h.with(|w| w.memory = 2 * 1024 * 1024 * 1024);
    h.with(|w| {
        w.texts.insert(
            "/opt/stratum-release/deploy/compose.pods-only.yml".into(),
            "services: {}\n".into(),
        );
    });
    let found = findings(&h, Profile::PodsOnly, ImageSource::Build);
    let f = fails(&found, "build-memory");
    let remedy = f.remedy.join(" ");
    assert!(
        remedy.contains("no images are published")
            && remedy.contains("--images pull is refused")
            && remedy.contains("another machine"),
        "{remedy}"
    );
    assert!(
        found.iter().all(|f| f.id != "memory"),
        "the pods-only minimum is met"
    );
}

fn warned(h: &FakeHost, id: &str) -> Finding {
    let found = full(h);
    let w = found
        .iter()
        .find(|f| f.id == id)
        .unwrap_or_else(|| panic!("no warning {id}: {found:#?}"))
        .clone();
    assert_eq!(w.severity, Severity::Warn, "{id} is a warning");
    assert!(
        w.why
            .contains("can read the bootstrap token and so can claim the node"),
        "{}",
        w.why
    );
    assert!(
        w.remedy[0].starts_with("Stratum will not change it"),
        "{:?}",
        w.remedy
    );
    assert_eq!(found.len(), 1, "only that warning: {found:#?}");
    w
}

#[test]
fn gd19_a_clean_existing_account_has_no_warning() {
    let h = FakeHost::healthy();
    h.with(|w| {
        w.accounts.insert("stratum-node".into(), clean_account(900));
    });
    assert_eq!(full(&h), Vec::new());
}

#[test]
fn gd19_warns_on_a_login_shell() {
    let h = FakeHost::healthy();
    h.with(|w| {
        let mut a = clean_account(900);
        a.shell = "/bin/bash".into();
        w.accounts.insert("stratum-node".into(), a);
    });
    assert!(warned(&h, "account-shell").found.contains("/bin/bash"));
}

#[test]
fn gd19_warns_on_a_usable_password_including_an_empty_one() {
    for field in [Some("$6$salt$hash".to_owned()), Some(String::new()), None] {
        let h = FakeHost::healthy();
        h.with(|w| {
            let mut a = clean_account(900);
            a.password_field = field;
            w.accounts.insert("stratum-node".into(), a);
        });
        warned(&h, "account-password");
    }
}

#[test]
fn gd19_warns_on_an_authorized_keys_file() {
    let h = FakeHost::healthy();
    h.with(|w| {
        let mut a = clean_account(900);
        a.has_authorized_keys = true;
        w.accounts.insert("stratum-node".into(), a);
    });
    warned(&h, "account-authorized-keys");
}

#[test]
fn gd19_warns_on_other_members_of_its_group() {
    let h = FakeHost::healthy();
    h.with(|w| {
        let mut a = clean_account(900);
        a.group_members = vec!["alice".into()];
        w.accounts.insert("stratum-node".into(), a);
    });
    assert!(warned(&h, "account-group").found.contains("alice"));
}

#[test]
fn gd19_warns_on_a_runtime_directory_not_at_mode_0700() {
    let h = FakeHost::healthy();
    h.with(|w| {
        let mut a = clean_account(900);
        a.runtime_dir_mode = Some(0o755);
        w.accounts.insert("stratum-node".into(), a);
    });
    assert!(warned(&h, "account-runtime-dir").found.contains("755"));
}

#[test]
fn gd17_listeners_that_cannot_be_listed_fail_closed() {
    let h = FakeHost::healthy();
    h.with(|w| w.ss_missing = true);
    fails(&full(&h), "listeners-unknown");
}

#[test]
fn gd17_a_node_account_that_is_user_id_0_or_an_alias_of_it_fails() {
    let h = FakeHost::healthy();
    h.with(|w| {
        w.accounts.insert("stratum-node".into(), clean_account(0));
    });
    let f = fails(&full(&h), "account-root");
    assert!(f.found.contains("user ID 0"), "{}", f.found);
}

#[test]
fn gd17_an_existing_node_account_without_the_subordinate_ranges_fails_with_commands() {
    let h = FakeHost::healthy();
    h.with(|w| {
        w.accounts.insert("stratum-node".into(), clean_account(900));
        w.without_subids.push("stratum-node".into());
    });
    let f = fails(&full(&h), "account-subids");
    assert!(
        f.why.contains("item 3")
            && f.remedy
                .iter()
                .any(|r| r.starts_with("usermod --add-subuids")),
        "{f:?}"
    );
}

#[test]
fn gd19_warns_on_membership_of_a_group_that_gives_root_power() {
    for group in ["docker", "sudo", "wheel"] {
        let h = FakeHost::healthy();
        h.with(|w| {
            let mut a = clean_account(900);
            a.supplementary_groups = vec![group.into(), "audio".into()];
            w.accounts.insert("stratum-node".into(), a);
        });
        let w = warned(&h, "account-privileged-group");
        assert!(
            w.found.contains(group) && !w.found.contains("audio"),
            "{}",
            w.found
        );
    }
}

#[test]
fn gd19_the_authorized_keys_warning_says_a_custom_file_is_not_inspected() {
    let h = FakeHost::healthy();
    h.with(|w| {
        let mut a = clean_account(900);
        a.has_authorized_keys = true;
        w.accounts.insert("stratum-node".into(), a);
    });
    assert!(warned(&h, "account-authorized-keys").remedy[0].contains("AuthorizedKeysFile"));
}

#[test]
fn gd17_a_tenant_account_to_create_needs_a_home_that_does_not_exist_yet() {
    let h = FakeHost::healthy();
    let (extras, slirp) = artifacts();
    let run = |home: Option<&Path>| {
        preflight::run(
            &h,
            &Input {
                profile: Profile::Full,
                images: ImageSource::Build,
                node_port: 7470,
                gate_port: 7471,
                release_dir: Path::new("/opt/stratum-release"),
                node_overrides: &[],
                state_dir: Path::new("/var/lib/stratum-host-state/forum"),
                node_user: "stratum-node",
                tenant_user: "stratum-jobs",
                tenant_home: home,
                extras: Some(&extras),
                slirp: Some(&slirp),
                extras_download: false,
                slirp_download: false,
            },
        )
    };
    fails(&run(None), "tenant-home-unset");
    h.with(|w| {
        w.dirs.push("/home/stratum-jobs".into());
    });
    fails(
        &run(Some(Path::new("/home/stratum-jobs"))),
        "tenant-home-exists",
    );
    // An existing tenant account needs neither.
    h.with(|w| {
        w.accounts.insert("stratum-jobs".into(), clean_account(950));
    });
    assert_eq!(run(None), Vec::new());
}

#[test]
fn gd19_the_primary_group_counts_too_and_the_wider_list_warns() {
    for group in ["lxd", "incus", "libvirt", "disk", "root"] {
        let h = FakeHost::healthy();
        h.with(|w| {
            let mut a = clean_account(900);
            a.primary_group = group.into();
            w.accounts.insert("stratum-node".into(), a);
        });
        assert!(warned(&h, "account-privileged-group").found.contains(group));
    }
}

#[test]
fn gd17_an_archive_with_a_wrong_digest_is_not_probed_for_its_architecture() {
    let h = FakeHost::healthy();
    h.with(|w| {
        w.files.insert(EXTRAS.into(), ("dd".repeat(32), Some(62)));
    });
    fails(&full(&h), "extras-checksum");
    assert_eq!(h.0.borrow().elf_probes, Vec::<std::path::PathBuf>::new());
}

#[test]
fn gd17_a_tenant_home_whose_parent_does_not_exist_fails() {
    let h = FakeHost::healthy();
    h.with(|w| w.dirs.clear());
    fails(&full(&h), "tenant-home-parent-missing");
}
