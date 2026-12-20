//! D17: the operator's project mounts file, its checks and the host check
//! (docs/expectations/project-mounts.md, PM2 to PM11, PM8's pin and PM20).

use std::fs;
use std::os::unix::fs::PermissionsExt as _;

use super::{did, image, node};
use crate::backend::{BindOptions, ContainerSpec};
use crate::cli::{CheckProjectMountsArgs, ServeArgs};
use crate::profile::{oneoff_spec, workspace_spec, OneOffSources, WorkspaceSockets};
use crate::projects::{
    check_ancestors, check_file_seen_owner, check_root_owned, check_seen_owner,
    check_source_on_disk, daemon_json_data_root, data_root_protected, Problem, ProjectMode,
    ProjectMounts, ProtectedPath, MAX_FILE_BYTES, RESERVED_DESTINATIONS,
};
use crate::validate::Ceilings;
use crate::wipe::MemberDir;
use stratum_work_wire::runner::SlotRole;

fn member(k: u8) -> String {
    did(k).to_string()
}

/// One `[[mount]]` table: `extra` is added inside it as written.
fn entry(member: &str, source: &str, extra: &str) -> String {
    format!("[[mount]]\nmember = \"{member}\"\nsource = \"{source}\"\n{extra}\n")
}

fn file(entries: &[String]) -> String {
    format!("version = 1\n{}", entries.concat())
}

fn parse(text: &str) -> Result<ProjectMounts, crate::projects::ProjectMountsError> {
    ProjectMounts::parse(text, "test.toml", &[])
}

#[track_caller]
fn refused(text: &str) -> Problem {
    match parse(text) {
        Ok(found) => panic!("accepted: {found:?}\n{text}"),
        Err(err) => err.problem().clone(),
    }
}

#[track_caller]
fn refused_source(source: &str) -> Problem {
    refused(&file(&[entry(&member(2), source, "")]))
}

#[track_caller]
fn refused_destination(destination: &str) -> Problem {
    refused(&file(&[entry(
        &member(2),
        "/srv/projects/example",
        &format!("destination = \"{destination}\""),
    )]))
}

/// PM2: each entry with its defaults: the destination is the source, the
/// mode `ro`; `rw` and an explicit destination are honoured.
#[test]
fn pm2_a_valid_file_gives_each_entry_with_its_defaults() {
    let mounts = parse(&file(&[
        entry(&member(2), "/srv/projects/example", ""),
        entry(
            &member(2),
            "/srv/projects/tools",
            "destination = \"/mnt/tools\"\nmode = \"rw\"",
        ),
        entry(&member(3), "/home/alice/notes", "mode = \"ro\""),
    ]))
    .expect("valid");
    let found: Vec<(String, &str, &str, ProjectMode)> = mounts
        .entries()
        .iter()
        .map(|e| (e.member().to_hex(), e.source(), e.destination(), e.mode()))
        .collect();
    assert_eq!(
        found,
        [
            (
                did(2).to_hex(),
                "/srv/projects/example",
                "/srv/projects/example",
                ProjectMode::ReadOnly
            ),
            (
                did(2).to_hex(),
                "/srv/projects/tools",
                "/mnt/tools",
                ProjectMode::ReadWrite
            ),
            (
                did(3).to_hex(),
                "/home/alice/notes",
                "/home/alice/notes",
                ProjectMode::ReadOnly
            ),
        ]
    );
    assert_eq!(mounts.member_count(), 2);
    let binds = mounts.bind_mounts(&did(2));
    assert_eq!(binds.len(), 2);
    assert!(binds[0].read_only && !binds[1].read_only);
    assert!(binds
        .iter()
        .all(|b| b.options == BindOptions::PrivateNonRecursive));
    assert!(mounts.bind_mounts(&did(4)).is_empty(), "no entry, no mount");
    // A file with no entry is valid and has none.
    assert!(parse("version = 1\n").expect("valid").is_empty());
}

/// PM3: the file must be a regular file, not a symlink, at most 64 KiB,
/// UTF-8 and not writable by group or others.
#[test]
fn pm3_the_file_is_refused_unless_it_is_a_small_private_regular_file() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let good = file(&[entry(&member(2), "/srv/projects/example", "")]);
    let write = |name: &str, bytes: &[u8], mode: u32| {
        let path = dir.path().join(name);
        fs::write(&path, bytes).expect("writes");
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).expect("mode");
        path
    };
    for mode in [0o644, 0o640, 0o600, 0o444] {
        let path = write(&format!("good-{mode:o}.toml"), good.as_bytes(), mode);
        let mounts = ProjectMounts::load(&path, &[]).expect("a valid file is read");
        assert_eq!(mounts.len(), 1, "mode {mode:o}");
    }
    let link = dir.path().join("link.toml");
    std::os::unix::fs::symlink(write("target.toml", good.as_bytes(), 0o644), &link)
        .expect("symlink");
    let mut big = good.clone().into_bytes();
    big.resize(usize::try_from(MAX_FILE_BYTES).expect("small") + 1, b'\n');
    let cases: [(std::path::PathBuf, Problem); 7] = [
        (link, Problem::Symlink),
        (dir.path().to_path_buf(), Problem::NotRegular),
        (
            write("big.toml", &big, 0o644),
            Problem::TooLarge(MAX_FILE_BYTES + 1),
        ),
        (
            write("group.toml", good.as_bytes(), 0o664),
            Problem::Writable,
        ),
        (
            write("other.toml", good.as_bytes(), 0o646),
            Problem::Writable,
        ),
        (
            write("latin1.toml", b"version = 1\n# \xe9\n", 0o644),
            Problem::NotUtf8,
        ),
        (
            dir.path().join("absent.toml"),
            Problem::Unreadable(std::io::ErrorKind::NotFound.to_string()),
        ),
    ];
    for (path, want) in cases {
        let err = ProjectMounts::load(&path, &[]).expect_err("refused");
        assert_eq!(err.problem(), &want, "{}", path.display());
        assert_eq!(err.entry(), None, "a fault of the file, not an entry");
        assert!(
            err.to_string()
                .starts_with(&format!("project mounts file {}: ", path.display())),
            "{err}"
        );
    }
    // Exactly 64 KiB is accepted.
    let mut max = good.into_bytes();
    max.resize(usize::try_from(MAX_FILE_BYTES).expect("small"), b'\n');
    ProjectMounts::load(&write("max.toml", &max, 0o644), &[]).expect("64 KiB is the limit");
}

/// PM4: unknown keys, a missing or unsupported version, a missing member or
/// source, and a mode other than `ro` or `rw` are refused.
#[test]
fn pm4_unknown_keys_versions_missing_fields_and_modes_are_refused() {
    let one = entry(&member(2), "/srv/projects/example", "");
    let syntax = [
        (
            "an unknown top-level key",
            format!("version = 1\nmounts = []\n{one}"),
        ),
        (
            "an unknown entry key",
            file(&[entry(
                &member(2),
                "/srv/projects/example",
                "recursive = true",
            )]),
        ),
        ("no version", one.clone()),
        (
            "no member",
            "version = 1\n[[mount]]\nsource = \"/srv/projects/example\"\n".to_owned(),
        ),
        (
            "no source",
            format!("version = 1\n[[mount]]\nmember = \"{}\"\n", member(2)),
        ),
        (
            "a mode that is not a string",
            file(&[entry(&member(2), "/srv/projects/example", "mode = true")]),
        ),
        ("not TOML", "version = 1\n[[mount]\n".to_owned()),
    ];
    for (what, text) in syntax {
        assert!(
            matches!(refused(&text), Problem::Syntax(_)),
            "{what}: {text}"
        );
    }
    assert_eq!(refused(&format!("version = 2\n{one}")), Problem::Version(2));
    assert_eq!(refused(&format!("version = 0\n{one}")), Problem::Version(0));
    for mode in ["RW", "readonly", "", "rw "] {
        assert_eq!(
            refused(&file(&[entry(
                &member(2),
                "/srv/projects/example",
                &format!("mode = \"{mode}\"")
            )])),
            Problem::Mode(mode.to_owned()),
            "{mode:?}"
        );
    }
}

/// PM5: a member must be `did:nostr:` and 64 lower-case hex digits.
#[test]
fn pm5_malformed_members_are_refused() {
    let hex = did(2).to_hex();
    for bad in [
        hex.clone(),
        format!("did:nostr:{}", hex.to_ascii_uppercase()),
        format!("did:nostr:{}", &hex[..63]),
        format!("did:nostr:{hex}0"),
        format!("did:key:{hex}"),
        "npub1qqqqqqqq".to_owned(),
        String::new(),
    ] {
        assert_eq!(
            refused(&file(&[entry(&bad, "/srv/projects/example", "")])),
            Problem::Member,
            "{bad:?}"
        );
    }
}

/// PM6: the form of a source, and the host trees it may not lie under.
#[test]
fn pm6_sources_must_be_normalised_and_outside_system_trees() {
    let form = [
        ("srv/projects/example", "is not absolute"),
        ("/", "is the root directory"),
        ("/srv/projects/example/", "ends with /"),
        ("/srv//projects", "has an empty component"),
        ("/srv/./projects", "has a . or .. component"),
        ("/srv/projects/../etc", "has a . or .. component"),
        ("/srv/projects/a\\tb", "contains a control character"),
        ("", "is empty"),
    ];
    for (source, reason) in form {
        assert_eq!(
            refused_source(source),
            Problem::SourceForm(reason),
            "{source:?}"
        );
    }
    for source in ["/srv", "/home", "/data"] {
        assert_eq!(refused_source(source), Problem::SourceTopLevel, "{source}");
    }
    assert_eq!(refused_source("/home/alice"), Problem::SourceHome);
    let system = [
        ("/proc/self", "/proc"),
        ("/sys/fs", "/sys"),
        ("/dev/shm", "/dev"),
        ("/run/user/1000", "/run"),
        ("/etc/stratum", "/etc"),
        ("/boot/efi", "/boot"),
        ("/root/projects", "/root"),
        ("/usr/local/src", "/usr"),
        ("/var/lib/docker", "/var"),
        ("/var/www/site", "/var"),
        ("/opt/tools", "/opt"),
        ("/tmp/scratch", "/tmp"),
        ("/lib64/x", "/lib64"),
    ];
    for (source, root) in system {
        assert_eq!(
            refused_source(source),
            Problem::SourceSystem(root),
            "{source}"
        );
    }
    for source in [
        "/home/alice/.ssh",
        "/home/tenant/.local/share/docker",
        "/srv/projects/.git",
        "/srv/.hidden/example",
    ] {
        assert_eq!(refused_source(source), Problem::SourceHidden, "{source}");
    }
    // Names that only begin like a system tree are not under it.
    for source in ["/varnish/projects", "/devel/example", "/srv/projects/run"] {
        parse(&file(&[entry(&member(2), source, "")])).expect(source);
    }
}

/// PM7: a source may not equal, lie under or contain a path the runner is
/// configured with; `ServeArgs` names every such flag, the lease bridge's
/// parent included.
#[test]
fn pm7_sources_are_kept_clear_of_the_runners_own_paths() {
    let protected = [
        ProtectedPath::new("--lease-bridge", "/srv/stratum/bridges/node/lease"),
        ProtectedPath::new("--workspace-cache-root", "/srv/stratum/cache/"),
    ];
    let check = |source: &str| {
        ProjectMounts::parse(&file(&[entry(&member(2), source, "")]), "t", &protected)
            .map(|_| ())
            .map_err(|err| err.problem().clone())
    };
    let refusals = [
        ("/srv/stratum/cache", "is", "/srv/stratum/cache"),
        (
            "/srv/stratum/cache/slot0",
            "lies under",
            "/srv/stratum/cache",
        ),
        (
            "/srv/stratum",
            "contains",
            "/srv/stratum/bridges/node/lease",
        ),
        (
            "/srv/stratum/bridges/node/lease/x",
            "lies under",
            "/srv/stratum/bridges/node/lease",
        ),
    ];
    for (source, relation, path) in refusals {
        match check(source) {
            Err(Problem::SourceProtected {
                relation: found,
                path: found_path,
                ..
            }) => assert_eq!((found, found_path.as_str()), (relation, path), "{source}"),
            other => panic!("{source}: {other:?}"),
        }
    }
    check("/srv/stratum-projects/example").expect("a sibling name is not under it");

    // The runner's own flags.
    let args = <ServeArgs as clap::Args>::augment_args(clap::Command::new("t"))
        .try_get_matches_from([
            "t",
            "--node",
            &node().to_string(),
            "--lease-bridge",
            "/srv/stratum/bridges/node/lease",
            "--workspace-source",
            "/srv/stratum/workspaces",
            "--workspace-egress-socket",
            "/srv/stratum/egress/egress.sock",
            "--workspace-memory-dir",
            "/srv/stratum/memory",
            "--workspace-gateway-dir",
            "/srv/stratum/gateway",
            "--workspace-telemetry-dir",
            "/srv/stratum/telemetry",
            "--workspace-sidecar-dir",
            "/srv/stratum/sidecars",
            "--workspace-skills-dir",
            "/srv/stratum/skills",
            "--workspace-floor-file",
            "/srv/stratum/floor.md",
            "--workspace-cache-root",
            "/srv/stratum/cache",
            "--workspace-auth-root",
            "/srv/stratum/auth",
            "--workspace-member-skills-root",
            "/srv/stratum/member-skills",
        ])
        .and_then(|matches| <ServeArgs as clap::FromArgMatches>::from_arg_matches(&matches))
        .expect("parses");
    let guarded = args.protected_host_paths();
    for source in [
        "/srv/stratum/bridges/node/runner",
        "/srv/stratum/workspaces/slot0",
        "/srv/stratum/egress",
        "/srv/stratum/memory/x",
        "/srv/stratum/gateway",
        "/srv/stratum/telemetry",
        "/srv/stratum/sidecars",
        "/srv/stratum/skills",
        "/srv/stratum/floor.md",
        "/srv/stratum/cache",
        "/srv/stratum/auth/slot1",
        "/srv/stratum/member-skills",
        "/srv/stratum",
    ] {
        let found = ProjectMounts::parse(&file(&[entry(&member(2), source, "")]), "t", &guarded)
            .expect_err(source);
        assert!(
            matches!(found.problem(), Problem::SourceProtected { .. }),
            "{source}: {found}"
        );
    }
    ProjectMounts::parse(
        &file(&[entry(&member(2), "/srv/projects/example", "")]),
        "t",
        &guarded,
    )
    .expect("an unrelated source");
}

/// PM8: the form of a destination, and the paths it may not equal, lie
/// under or contain.
#[test]
fn pm8_destinations_are_kept_clear_of_the_workspaces_own_paths() {
    assert_eq!(
        refused_destination("mnt/x"),
        Problem::DestinationForm("is not absolute")
    );
    assert_eq!(
        refused_destination("/"),
        Problem::DestinationForm("is the root directory")
    );
    assert_eq!(
        refused_destination("/mnt/../workspace"),
        Problem::DestinationForm("has a . or .. component")
    );
    let reserved = [
        ("/workspace", "is", "/workspace"),
        ("/workspace/project", "lies under", "/workspace"),
        ("/tmp", "is", "/tmp"),
        ("/home/stratum/project", "lies under", "/home/stratum"),
        ("/home", "contains", "/home/stratum"),
        ("/cache/x", "lies under", "/cache"),
        ("/run/sidecars", "lies under", "/run"),
        ("/etc/claude-code", "lies under", "/etc"),
        ("/var/lib/stratum-skills-member", "lies under", "/var"),
        ("/usr/local/bin", "lies under", "/usr"),
        ("/proc", "is", "/proc"),
    ];
    for (destination, relation, path) in reserved {
        assert_eq!(
            refused_destination(destination),
            Problem::DestinationReserved { relation, path },
            "{destination}"
        );
    }
    for destination in [
        "/home/alice/proj",
        "/mnt/tools",
        "/srv/projects/x",
        "/projects",
    ] {
        parse(&file(&[entry(
            &member(2),
            "/srv/projects/example",
            &format!("destination = \"{destination}\""),
        )]))
        .expect(destination);
    }
}

/// Whether `path` equals, lies under or contains a reserved destination.
fn reserved(path: &str) -> bool {
    RESERVED_DESTINATIONS.iter().any(|root| {
        path == *root
            || path.starts_with(&format!("{root}/"))
            || root.starts_with(&format!("{path}/"))
    })
}

/// PM8's pin: every target the runner mounts anything at, in a workspace
/// with every option on, in a job and in a wipe or check container, is
/// reserved, so no project mount can sit on, under or over one.
#[test]
fn pm8_every_fixed_mount_target_is_reserved() {
    let sockets = WorkspaceSockets {
        egress_socket: Some("/h/egress/egress.sock".to_owned()),
        memory_socket: Some("/h/memory/m/memory.sock".to_owned()),
        gateway_socket: Some("/h/gateway/g/gateway.sock".to_owned()),
        telemetry_dir: Some("/h/telemetry".to_owned()),
        sidecar_dir: Some("/h/sidecars".to_owned()),
        skills_dir: Some("/h/skills".to_owned()),
        member_apps_dir: Some("/h/apps".to_owned()),
        floor_file: Some("/h/floor.md".to_owned()),
        cache_source: Some("/h/cache/slot0".to_owned()),
        auth_source: Some("/h/auth/slot0".to_owned()),
        member_skills_source: Some("/h/member-skills/slot0".to_owned()),
        extra_hosts: Vec::new(),
        cdi_devices: Vec::new(),
        project_mounts: Vec::new(),
    };
    let workspace = workspace_spec(
        &node(),
        &did(2),
        1,
        "slot0",
        "/h/ws/slot0",
        &image(1),
        &Ceilings::DEFAULT,
        &sockets,
        &crate::profile::WorkspaceSizing::default(),
    );
    let job = crate::profile::build_spec(
        &node(),
        super::BRIDGE,
        &super::request(did(2), super::lease(1)),
    );
    let dirs: Vec<(MemberDir, String)> = MemberDir::ALL
        .into_iter()
        .map(|dir| (dir, format!("/h/{}", dir.name())))
        .collect();
    let oneoff = oneoff_spec(
        &node(),
        SlotRole::Wipe,
        "slot0",
        &image(9),
        OneOffSources {
            slot: "/h/ws/slot0",
            report: "/h/ws/markers/reports/slot0.json",
            member_dirs: &dirs,
        },
    );
    let specs: [&ContainerSpec; 3] = [&workspace, &job, &oneoff];
    let mut targets: Vec<&str> = Vec::new();
    for spec in specs {
        targets.extend(spec.mounts.iter().map(|m| m.target.as_str()));
        targets.extend(spec.tmpfs.keys().map(String::as_str));
    }
    assert!(targets.len() > 15, "every option is on: {targets:?}");
    for target in targets {
        assert!(reserved(target), "{target} is not reserved");
        assert!(
            matches!(
                refused_destination(target),
                Problem::DestinationReserved { .. }
            ),
            "{target}"
        );
    }
}

/// PM9: default 16 entries per member; no duplicate or nested destination
/// and no repeated source within one member.
#[test]
fn pm9_per_member_limits_duplicates_and_nesting() {
    let many = |n: usize, k: u8| -> Vec<String> {
        (0..n)
            .map(|i| entry(&member(k), &format!("/srv/projects/p{i}"), ""))
            .collect()
    };
    let sixteen = parse(&file(&many(16, 2))).expect("16 entries");
    assert_eq!(sixteen.len(), 16);
    let mut both = many(16, 2);
    both.extend((0..16).map(|i| entry(&member(3), &format!("/srv/projects/p{i}"), "")));
    parse(&file(&both)).expect("16 each for two members");
    let err = parse(&file(&many(17, 2))).expect_err("17");
    assert_eq!(
        (err.problem(), err.entry()),
        (&Problem::TooMany(16), Some(17))
    );

    let configured = |limit, n| format!("max_per_member = {limit}\n{}", file(&many(n, 2)));
    parse(&configured(32, 32)).expect("32 with opt-in");
    let err = parse(&configured(32, 33)).expect_err("33");
    assert_eq!(
        (err.problem(), err.entry()),
        (&Problem::TooMany(32), Some(33))
    );
    for invalid in [0, 33] {
        let err = parse(&configured(invalid, 0)).expect_err("invalid limit");
        assert_eq!(err.problem(), &Problem::InvalidLimit);
    }
    parse(&configured(1, 2)).expect_err("lower operator limit");

    let cases = [
        (
            vec![
                entry(&member(2), "/srv/projects/a", "destination = \"/mnt/x\""),
                entry(&member(2), "/srv/projects/b", "destination = \"/mnt/x\""),
            ],
            Problem::DuplicateDestination(1),
        ),
        (
            vec![
                entry(&member(2), "/srv/projects/a", "destination = \"/mnt/x\""),
                entry(&member(2), "/srv/projects/b", "destination = \"/mnt/x/y\""),
            ],
            Problem::NestedDestination(1),
        ),
        (
            vec![
                entry(&member(2), "/srv/projects/a", "destination = \"/mnt/x/y\""),
                entry(&member(2), "/srv/projects/b", "destination = \"/mnt/x\""),
            ],
            Problem::NestedDestination(1),
        ),
        (
            vec![
                entry(&member(2), "/srv/projects/a", ""),
                entry(&member(2), "/srv/projects/a", "destination = \"/mnt/a\""),
            ],
            Problem::DuplicateSource(1),
        ),
    ];
    for (entries, want) in cases {
        let err = parse(&file(&entries)).expect_err("refused");
        assert_eq!(
            (err.problem(), err.entry()),
            (&want, Some(2)),
            "{entries:?}"
        );
    }
    // Two members may use the same destination, each in their own workspace.
    parse(&file(&[
        entry(&member(2), "/srv/projects/a", "destination = \"/mnt/x\""),
        entry(&member(3), "/srv/projects/b", "destination = \"/mnt/x\""),
    ]))
    .expect("one destination in two workspaces");
}

/// PM10: a source strictly inside another entry's source is refused, for
/// any member; two members may name the same source read-only.
#[test]
fn pm10_nested_sources_are_refused_and_shared_read_only_sources_allowed() {
    for (first, second) in [
        ((2, "/srv/projects"), (3, "/srv/projects/example")),
        ((2, "/srv/projects/example"), (3, "/srv/projects")),
        ((2, "/srv/projects"), (2, "/srv/projects/example")),
    ] {
        let err = parse(&file(&[
            entry(&member(first.0), first.1, "destination = \"/mnt/a\""),
            entry(&member(second.0), second.1, "destination = \"/mnt/b\""),
        ]))
        .expect_err("nested");
        assert_eq!(
            (err.problem(), err.entry()),
            (&Problem::NestedSource(1), Some(2)),
            "{first:?} {second:?}"
        );
    }
    let shared = parse(&file(&[
        entry(&member(2), "/srv/projects/example", "mode = \"ro\""),
        entry(&member(3), "/srv/projects/example", ""),
    ]))
    .expect("two members, one checkout, read-only");
    assert_eq!(shared.member_count(), 2);
}

/// PM27: two members may not share a source when either entry is `rw`,
/// in either order.
#[test]
fn pm27_a_source_shared_by_two_members_is_refused_when_either_is_rw() {
    for (first, second) in [("rw", "ro"), ("ro", "rw"), ("rw", "rw"), ("rw", "")] {
        let err = parse(&file(&[
            entry(
                &member(2),
                "/srv/projects/example",
                &format!("mode = \"{first}\""),
            ),
            entry(
                &member(3),
                "/srv/projects/example",
                &if second.is_empty() {
                    String::new()
                } else {
                    format!("mode = \"{second}\"")
                },
            ),
        ]))
        .expect_err("a shared writable checkout");
        assert_eq!(
            (err.problem(), err.entry()),
            (&Problem::SharedReadWrite(1), Some(2)),
            "{first} {second}"
        );
    }
}

/// PM28: the owner the runner sees must be one host root may show as:
/// uid 0 without a user namespace, the overflow uid within one.
#[test]
fn pm28_the_runner_refuses_a_file_root_may_not_own() {
    let identity = "         0          0 4294967295\n";
    let rootless = "         0       1000          1\n         1     100000      65536\n";
    assert_eq!(check_seen_owner(0, identity, 65534), Ok(()));
    for uid in [1000, 65532, 65534] {
        assert_eq!(
            check_seen_owner(uid, identity, 65534),
            Err(Problem::NotRootOwned(uid)),
            "identity map, uid {uid}"
        );
    }
    assert_eq!(check_seen_owner(65534, rootless, 65534), Ok(()));
    for uid in [0, 1, 65532, 1000] {
        assert_eq!(
            check_seen_owner(uid, rootless, 65534),
            Err(Problem::NotRootOwned(uid)),
            "user namespace, uid {uid}"
        );
    }
    // Another overflow uid configured on the host.
    assert_eq!(check_seen_owner(4242, rootless, 4242), Ok(()));
    // An empty map is no evidence of the identity map: only the overflow
    // uid is accepted, so uid 0 (the tenant user, under rootless) is not.
    assert_eq!(
        check_seen_owner(0, "", 65534),
        Err(Problem::NotRootOwned(0))
    );
    assert_eq!(check_seen_owner(65534, "", 65534), Ok(()));

    // The file as the runner reads it: this test's own file is not root's
    // unless the test runs as root.
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().join("project-mounts.toml");
    fs::write(&path, b"version = 1\n").expect("writes");
    let mine = rustix::process::getuid().as_raw();
    let err = check_file_seen_owner(&path, identity, 65534);
    if mine == 0 {
        err.expect("root's file");
    } else {
        let err = err.expect_err("not root's");
        assert_eq!(err.problem(), &Problem::NotRootOwned(mine));
        assert!(err.to_string().contains("project-mounts.toml"), "{err}");
    }
}

fn serve_args(extra: &[&str]) -> ServeArgs {
    let node = node().to_string();
    let mut argv = vec![
        "t",
        "--node",
        &node,
        "--lease-bridge",
        "/srv/stratum/bridges/node/lease",
    ];
    argv.extend_from_slice(extra);
    <ServeArgs as clap::Args>::augment_args(clap::Command::new("t"))
        .try_get_matches_from(argv)
        .and_then(|matches| <ServeArgs as clap::FromArgMatches>::from_arg_matches(&matches))
        .expect("parses")
}

/// PM29: the runner protects the file's host path and its directory, and
/// needs that path whenever it reads a file; the host check protects the
/// same paths, from the same flags, read by the same code.
#[test]
fn pm29_the_file_and_its_directory_are_protected() {
    let args = serve_args(&[
        "--project-mounts-host-file",
        "/srv/stratum/config/project-mounts.toml",
        "--workspace-cache-root",
        "/srv/stratum/cache",
    ]);
    let guarded = args.protected_host_paths();
    for source in [
        "/srv/stratum/config",
        "/srv/stratum/config/project-mounts.toml",
        "/srv/stratum",
    ] {
        let found = ProjectMounts::parse(&file(&[entry(&member(2), source, "")]), "t", &guarded)
            .expect_err(source);
        assert!(
            matches!(found.problem(), Problem::SourceProtected { .. }),
            "{source}: {found}"
        );
    }
    ProjectMounts::parse(
        &file(&[entry(&member(2), "/srv/projects/example", "")]),
        "t",
        &guarded,
    )
    .expect("an unrelated source");

    // A file without its host path is refused before it is read.
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().join("project-mounts.toml");
    fs::write(&path, file(&[entry(&member(2), "/srv/projects/a", "")])).expect("writes");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("mode");
    let without = serve_args(&["--project-mounts-file", path.to_str().expect("utf-8")]);
    let message = format!("{:#}", without.project_mounts().expect_err("refused"));
    assert!(message.contains("--project-mounts-host-file"), "{message}");
    let relative = serve_args(&[
        "--project-mounts-file",
        path.to_str().expect("utf-8"),
        "--project-mounts-host-file",
        "project-mounts.toml",
    ]);
    let message = format!("{:#}", relative.project_mounts().expect_err("refused"));
    assert!(message.contains("absolute"), "{message}");

    // The host check: the same flags give the same protected paths, plus
    // the file and its directory, whether or not the flags are given.
    let check = <CheckProjectMountsArgs as clap::Args>::augment_args(clap::Command::new("t"))
        .try_get_matches_from([
            "t",
            "--file",
            "/srv/stratum/config/project-mounts.toml",
            "--lease-bridge",
            "/srv/stratum/bridges/node/lease",
            "--workspace-cache-root",
            "/srv/stratum/cache",
        ])
        .and_then(|m| <CheckProjectMountsArgs as clap::FromArgMatches>::from_arg_matches(&m))
        .expect("parses");
    let host: Vec<String> = check
        .protected()
        .iter()
        .map(|p| p.path().to_owned())
        .collect();
    for path in guarded.iter().map(|p| p.path().to_owned()) {
        assert!(host.contains(&path), "{path} in {host:?}");
    }
    let bare = <CheckProjectMountsArgs as clap::Args>::augment_args(clap::Command::new("t"))
        .try_get_matches_from(["t", "--file", "/srv/stratum/project-mounts.toml"])
        .and_then(|m| <CheckProjectMountsArgs as clap::FromArgMatches>::from_arg_matches(&m))
        .expect("parses");
    let host: Vec<String> = bare
        .protected()
        .iter()
        .map(|p| p.path().to_owned())
        .collect();
    for path in [
        "/srv/stratum/project-mounts.toml",
        "/srv/stratum",
        "/var/lib/docker",
        "/var/lib/containerd",
    ] {
        assert!(host.iter().any(|p| p == path), "{path} in {host:?}");
    }
}

/// PM29 through links: the host check, which sees host paths, also
/// protects the file and its directory as their canonical paths, so a
/// source naming the directory behind a link to it is refused. The runner
/// in its container compares the text it is given.
#[test]
fn pm29_the_host_check_protects_the_file_behind_a_link() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let real = dir.path().join("real");
    fs::create_dir(&real).expect("a directory");
    fs::write(real.join("project-mounts.toml"), b"version = 1\n").expect("writes");
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&real, &link).expect("a link");
    let named = link.join("project-mounts.toml");
    let check = <CheckProjectMountsArgs as clap::Args>::augment_args(clap::Command::new("t"))
        .try_get_matches_from(["t", "--file", named.to_str().expect("utf-8")])
        .and_then(|m| <CheckProjectMountsArgs as clap::FromArgMatches>::from_arg_matches(&m))
        .expect("parses");
    let host: Vec<String> = check
        .protected()
        .iter()
        .map(|p| p.path().to_owned())
        .collect();
    let canonical = fs::canonicalize(&real).expect("canonical");
    for path in [
        canonical.display().to_string(),
        canonical.join("project-mounts.toml").display().to_string(),
        link.display().to_string(),
    ] {
        assert!(host.contains(&path), "{path} in {host:?}");
    }
}

/// PM30: the tenant daemon's data root is protected; an empty or `/`
/// answer is ignored. The host check reads `data-root` from the host
/// daemon's configuration.
#[test]
fn pm30_the_daemon_data_root_is_protected() {
    let mounts = parse(&file(&[
        entry(&member(2), "/srv/projects/example", ""),
        entry(&member(3), "/srv/tenant/work", ""),
    ]))
    .expect("valid");
    for (root, refused_entry) in [
        ("/srv/tenant/work/.local/share/docker", Some(2)),
        ("/srv/tenant", Some(2)),
        ("/srv/projects/example", Some(1)),
        ("/srv/docker", None),
    ] {
        let found = mounts.check_protected(&data_root_protected(Some(root)));
        match refused_entry {
            None => found.expect(root),
            Some(number) => {
                let err = found.expect_err(root);
                assert_eq!(err.entry(), Some(number), "{root}");
                assert!(
                    matches!(err.problem(), Problem::SourceProtected { .. }),
                    "{root}: {err}"
                );
            }
        }
    }
    for ignored in [None, Some(""), Some("/"), Some("relative/docker")] {
        assert!(data_root_protected(ignored).is_empty(), "{ignored:?}");
    }
    assert_eq!(
        daemon_json_data_root(r#"{"data-root": "/srv/docker", "log-driver": "journald"}"#),
        Some("/srv/docker".to_owned())
    );
    for none in ["{}", "not json", r#"{"data-root": 3}"#, ""] {
        assert_eq!(daemon_json_data_root(none), None, "{none}");
    }
}

/// PM8's image assumption, the cheap part: no workspace Dockerfile makes a
/// symbolic link (`ln -s`), so none adds a top-level link a destination
/// could resolve through into a reserved tree. Not sound: `COPY extra/ /`
/// in the workhorse file copies a build context this test cannot see, and
/// a base image may bring links. PM31 checks the built image on a host.
#[test]
fn pm8_no_workspace_dockerfile_makes_a_symbolic_link() {
    let deploy = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy");
    let mut seen = 0;
    for found in fs::read_dir(&deploy).expect("the deploy directory") {
        let path = found.expect("an entry").path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if !name.starts_with("Dockerfile.workspace") {
            continue;
        }
        seen += 1;
        let text = fs::read_to_string(&path).expect("readable");
        for (number, line) in text.lines().enumerate() {
            let words: Vec<&str> = line.split_whitespace().collect();
            let links = words
                .windows(2)
                .any(|pair| pair[0] == "ln" && pair[1].starts_with('-') && pair[1].contains('s'));
            assert!(!links, "{name}:{}: {line}", number + 1);
        }
    }
    assert!(seen >= 3, "the workspace Dockerfiles are found: {seen}");
}

/// PM30, the tenant user's home: a source in, at or over it is refused.
/// The host check takes it as `--tenant-home`; the runner, which is not
/// told it, infers it from a rootless data root at its default place
/// (`<home>/.local/share/docker`), and from no other data root.
#[test]
fn pm30_the_tenant_home_is_protected() {
    let mounts = parse(&file(&[
        entry(&member(2), "/srv/projects/example", ""),
        entry(&member(3), "/srv/tenant/bin", ""),
    ]))
    .expect("valid");
    let inferred: Vec<String> = data_root_protected(Some("/srv/tenant/.local/share/docker"))
        .iter()
        .map(|p| p.path().to_owned())
        .collect();
    assert_eq!(
        inferred,
        ["/srv/tenant/.local/share/docker", "/srv/tenant"],
        "the data root, then the home it implies"
    );
    let err = mounts
        .check_protected(&data_root_protected(Some(
            "/srv/tenant/.local/share/docker",
        )))
        .expect_err("a source in the tenant home");
    assert_eq!(err.entry(), Some(2));
    assert!(
        matches!(err.problem(), Problem::SourceProtected { .. }),
        "{err}"
    );
    // Another data root, or one whose home would be `/`: the data root
    // alone.
    for elsewhere in ["/srv/docker", "/srv/tenant/docker", "/.local/share/docker"] {
        assert_eq!(
            data_root_protected(Some(elsewhere)).len(),
            1,
            "{elsewhere}: no home is inferred"
        );
    }

    let check = <CheckProjectMountsArgs as clap::Args>::augment_args(clap::Command::new("t"))
        .try_get_matches_from([
            "t",
            "--file",
            "/srv/stratum/project-mounts.toml",
            "--tenant-home",
            "/srv/tenant",
        ])
        .and_then(|m| <CheckProjectMountsArgs as clap::FromArgMatches>::from_arg_matches(&m))
        .expect("parses");
    let guarded = check.protected();
    assert!(
        guarded.iter().any(|p| p.path() == "/srv/tenant"),
        "{guarded:?}"
    );
    let err = mounts.check_protected(&guarded).expect_err("refused");
    assert_eq!(err.entry(), Some(2), "{err}");
}

/// PM30 through links: the host check protects the tenant home as given
/// and as its canonical path, so with `/home/alice` a link to
/// `/data/alice`, a source under `/data/alice` is refused.
#[test]
fn pm30_the_host_check_protects_the_tenant_home_behind_a_link() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let real = dir.path().join("data-alice");
    fs::create_dir(&real).expect("a directory");
    let link = dir.path().join("home-alice");
    std::os::unix::fs::symlink(&real, &link).expect("a link");
    let check = <CheckProjectMountsArgs as clap::Args>::augment_args(clap::Command::new("t"))
        .try_get_matches_from([
            "t",
            "--file",
            "/srv/stratum/project-mounts.toml",
            "--tenant-home",
            link.to_str().expect("utf-8"),
        ])
        .and_then(|m| <CheckProjectMountsArgs as clap::FromArgMatches>::from_arg_matches(&m))
        .expect("parses");
    let guarded: Vec<String> = check
        .protected()
        .iter()
        .map(|p| p.path().to_owned())
        .collect();
    let canonical = fs::canonicalize(&real).expect("canonical");
    for path in [link.display().to_string(), canonical.display().to_string()] {
        assert!(guarded.contains(&path), "{path} in {guarded:?}");
    }
}

/// PM11: a refusal names the file, the entry's number, its member and its
/// source, and `ServeArgs` refuses the whole file.
#[test]
fn pm11_a_refusal_names_the_file_entry_member_and_source() {
    let text = file(&[
        entry(&member(2), "/srv/projects/example", ""),
        entry(&member(3), "/etc/secrets", ""),
    ]);
    let err = ProjectMounts::parse(&text, "/run/project-mounts/project-mounts.toml", &[])
        .expect_err("refused");
    let hex = did(3).to_hex();
    assert_eq!(
        err.to_string(),
        format!(
            "project mounts file /run/project-mounts/project-mounts.toml: entry 2 \
             (member did:nostr:{}…, source \"/etc/secrets\"): source lies under /etc, \
             a host system directory",
            &hex[..16]
        )
    );
    let bad_member =
        parse(&file(&[entry("did:nostr:XYZ", "/srv/projects/a", "")])).expect_err("refused");
    assert!(
        bad_member
            .to_string()
            .contains("entry 1 (member \"did:nostr:XYZ\", source \"/srv/projects/a\")"),
        "{bad_member}"
    );

    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().join("project-mounts.toml");
    fs::write(&path, &text).expect("writes");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("mode");
    let args = <ServeArgs as clap::Args>::augment_args(clap::Command::new("t"))
        .try_get_matches_from([
            "t",
            "--node",
            &node().to_string(),
            "--lease-bridge",
            "/srv/stratum/bridges/node/lease",
            "--project-mounts-file",
            path.to_str().expect("utf-8"),
            "--project-mounts-host-file",
            "/srv/stratum/project-mounts.toml",
        ])
        .and_then(|matches| <ServeArgs as clap::FromArgMatches>::from_arg_matches(&matches))
        .expect("parses");
    let message = format!("{:#}", args.project_mounts().expect_err("refused"));
    assert!(message.contains("entry 2"), "{message}");
    // The empty flag is off.
    let off = <ServeArgs as clap::Args>::augment_args(clap::Command::new("t"))
        .try_get_matches_from([
            "t",
            "--node",
            &node().to_string(),
            "--lease-bridge",
            "/x/lease",
        ])
        .and_then(|matches| <ServeArgs as clap::FromArgMatches>::from_arg_matches(&matches))
        .expect("parses");
    assert!(off.project_mounts().expect("off").is_empty());
}

/// PM20: the host check refuses a missing source, a source that is not a
/// directory and a symlink in any component, and accepts a real directory;
/// it refuses a file not owned by root.
#[test]
fn pm20_the_host_check_examines_each_source() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    // The temporary directory's own path may run through a link.
    let base = fs::canonicalize(dir.path()).expect("canonical");
    let real = base.join("real");
    fs::create_dir_all(real.join("project")).expect("dirs");
    fs::write(base.join("file"), b"x").expect("file");
    std::os::unix::fs::symlink(&real, base.join("link")).expect("symlink");
    let text = |path: std::path::PathBuf| path.to_str().expect("utf-8").to_owned();

    check_source_on_disk(&text(real.join("project"))).expect("a real directory");
    assert_eq!(
        check_source_on_disk(&text(base.join("absent/project"))),
        Err(Problem::Missing(text(base.join("absent"))))
    );
    assert_eq!(
        check_source_on_disk(&text(base.join("file"))),
        Err(Problem::NotDirectory)
    );
    assert_eq!(
        check_source_on_disk(&text(base.join("link/project"))),
        Err(Problem::SymlinkComponent(text(base.join("link"))))
    );
    assert_eq!(
        check_source_on_disk(&text(base.join("link"))),
        Err(Problem::SymlinkComponent(text(base.join("link"))))
    );

    let owned = base.join("project-mounts.toml");
    fs::write(&owned, b"version = 1\n").expect("writes");
    if rustix::process::getuid().is_root() {
        check_root_owned(&owned).expect("root's file, under a root test run");
    } else {
        let err = check_root_owned(&owned).expect_err("not root's");
        assert!(matches!(err.problem(), Problem::NotRootOwned(_)), "{err}");
    }
    // Every ancestor directory of the file must be root's and not writable
    // by group or others: a temporary directory is neither.
    let err = check_ancestors(&owned).expect_err("a temporary directory's file");
    assert!(
        matches!(err.problem(), Problem::AncestorNotRootOnly(_)),
        "{err}"
    );
    // A directory tree root keeps to itself passes.
    let system = std::path::Path::new("/usr/bin/env");
    if fs::symlink_metadata("/usr")
        .is_ok_and(|meta| std::os::unix::fs::MetadataExt::uid(&meta) == 0)
    {
        check_ancestors(system).expect("/usr and / are root's");
    }
    // An empty list passes the source check.
    ProjectMounts::default()
        .check_sources()
        .expect("nothing to check");
}

/// PM2: the example in `deploy/examples` is a valid file.
#[test]
fn pm2_the_deploy_example_is_a_valid_file() {
    let text = include_str!("../../../../deploy/examples/project-mounts.example.toml");
    // The example names no real key: copied as it is, it is refused.
    assert!(
        !text.contains("79be667ef9dcbbac"),
        "the example member is a placeholder, not the generator point"
    );
    assert!(
        matches!(
            parse(text).map_err(|err| err.problem().clone()),
            Err(Problem::Member)
        ),
        "the placeholder is refused as it stands"
    );
    let text = text.replace("did:nostr:<64 lower-case hex>", &member(2));
    let mounts = parse(&text).expect("the example is valid with a member filled in");
    assert_eq!(mounts.len(), 3);
    assert_eq!(mounts.entries()[2].destination(), "/mnt/datasheets");
}
