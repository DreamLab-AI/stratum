//! `stratum connect` against the real host half: the claim exchange of rows
//! `GD42`, `GD42a`, `GD43a` and `GD44` of `docs/expectations/guided-deployment.md`.
//!
//! The host is `stratum-deploy`'s claim phase with its fake host seams and a
//! node that is the real store behind a fake. The operator is the real
//! `stratum connect` code path ([`Session::connect_exchange`]), reaching the
//! exchange directory through a stand-in `ssh` program: a script that drops
//! the ssh options and the destination and runs the remote command with the
//! local shell. Nothing here has run over a real ssh or on a host.
mod common;

#[cfg(test)]
mod connect_tests {
    use super::common;

    use std::cell::RefCell;
    use std::os::unix::fs::PermissionsExt as _;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use std::time::Duration;

    use common::claim_rig::{rig, Rig};
    use stratum_node_cli::{
        CliError, Confirmation, ConnectOptions, ConnectVia, Output, OutputFormat, Session,
    };
    use stratum_node_config::exchange::{
        ChallengeFile, ResultFile, AUTHORIZATION_FILE, CHALLENGE_FILE,
    };
    use stratum_node_core::{ClaimBody, DidNostr, NostrSecretKey, Sha256Digest};

    /// A stand-in `ssh`: skips the options up to `--`, then the destination,
    /// and runs the remote command with `sh -c`. A `skew` file beside it moves
    /// the clock the command `date -u +%s` reports.
    fn stand_in_ssh(dir: &Path, skew_secs: i64) -> PathBuf {
        let path = dir.join("ssh");
        let script = format!(
            "#!/bin/sh\nwhile [ \"$1\" != \"--\" ]; do shift; done\nshift\nshift\n\
             printf '%s\\n--\\n' \"$1\" >> \"$(dirname \"$0\")/commands.log\"\n\
             case \"$1\" in \"sh -c '\"*) ;; *) echo 'fish: syntax error' >&2; exit 127;; esac\n\
             if [ \"$1\" = \"sh -c 'date -u +%s'\" ]; then echo $(( $(date +%s) + ({skew_secs}) )); exit 0; fi\n\
             exec sh -c \"$1\"\n"
        );
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    fn options_for(rig: &Rig, ssh: &Path) -> ConnectOptions {
        let exchange = rig.exchange_dir();
        let mut options = ConnectOptions::new(
            ConnectVia::Ssh("alice@host.example".into()),
            exchange.to_str().unwrap(),
            rig.node.did(),
            7470,
        );
        options.ssh_program = ssh.to_owned();
        options.confirmation = Confirmation::Assumed;
        options.result_wait = Duration::from_secs(30);
        options.poll = Duration::from_millis(50);
        options
    }

    fn session_for(rig: &Rig) -> Session {
        Session::new(
            "http://127.0.0.1:1".parse().unwrap(),
            Some(rig.operator.key_file.clone()),
            Output::new(OutputFormat::Human),
        )
    }

    fn challenge_in(rig: &Rig) -> ChallengeFile {
        ChallengeFile::from_bytes(&std::fs::read(rig.exchange_dir().join(CHALLENGE_FILE)).unwrap())
            .unwrap()
    }

    /// The hash the host's own claim body binds: what the operator reads on the
    /// host flow's screen and passes to a connect that has no terminal.
    fn shown_hash(file: &ChallengeFile) -> Sha256Digest {
        ClaimBody::parse(file.claim_body.as_bytes())
            .unwrap()
            .config_sha256()
    }

    type Outcome = Rc<RefCell<Option<Result<ResultFile, CliError>>>>;
    type Handle = Rc<RefCell<Option<std::thread::JoinHandle<Result<ResultFile, CliError>>>>>;

    /// Runs the host's claim phase. When the host asks for Enter, `act` runs as
    /// the operator's machine. The input ends after one Enter.
    fn host_run(rig: &Rig, act: impl FnMut() + 'static) -> common::claim_rig::Ran {
        let mut person = rig.person(act);
        person.eof_after = Some(1);
        rig.run_with(person)
    }

    /// The operator's whole `stratum connect` exchange, with the host waiting.
    /// It runs on a thread while the host waits for the signed request, as the
    /// two programs do on two machines.
    fn operator_thread(rig: &Rig, options: ConnectOptions) -> impl FnMut() + 'static {
        let session = session_for(rig);
        let dir = rig.exchange_dir();
        let handle: Handle = Rc::default();
        let stash = Rc::clone(&handle);
        STASH.with(|s| *s.borrow_mut() = Some(handle));
        move || {
            let session = session.clone();
            let mut options = options.clone();
            options.expect_config_sha256 = Some(shown_hash(
                &ChallengeFile::from_bytes(&std::fs::read(dir.join(CHALLENGE_FILE)).unwrap())
                    .unwrap(),
            ));
            *stash.borrow_mut() = Some(std::thread::spawn(move || {
                session.connect_exchange(&options)
            }));
            // The host reads the file only once the operator says it is there.
            for _ in 0..400 {
                if dir.join(AUTHORIZATION_FILE).exists() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }

    thread_local! {
        static STASH: RefCell<Option<Handle>> = const { RefCell::new(None) };
    }

    fn finished() -> Result<ResultFile, CliError> {
        let handle = STASH
            .with(|s| s.borrow().clone())
            .unwrap()
            .borrow_mut()
            .take()
            .expect("the operator ran");
        handle.join().expect("the operator thread did not panic")
    }

    /// Runs `connect_exchange` once, from the hook, and keeps what it returned.
    fn once(
        rig: &Rig,
        options: ConnectOptions,
        before: impl Fn() + 'static,
    ) -> (Outcome, impl FnMut()) {
        let session = session_for(rig);
        let outcome: Outcome = Rc::default();
        let kept = Rc::clone(&outcome);
        (outcome, move || {
            before();
            *kept.borrow_mut() = Some(session.connect_exchange(&options));
        })
    }

    fn refused(outcome: &Outcome) -> String {
        match outcome.borrow().as_ref().expect("connect ran") {
            Err(CliError::Refused(text)) => text.clone(),
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    // ------------------------------------------------------------------ GD42

    #[test]
    fn gd42_connect_signs_the_hosts_challenge_and_the_host_claims_the_node() {
        let rig = rig();
        let bin = tempfile::tempdir().unwrap();
        let ssh = stand_in_ssh(bin.path(), 0);
        let hook = operator_thread(&rig, options_for(&rig, &ssh));
        let ran = host_run(&rig, hook);
        assert!(ran.result.is_ok(), "{:?}\n{}", ran.result, ran.out);
        let result = finished().expect("connect reports the claim from result.json");
        assert_eq!(result.administrator, rig.operator.did());
        assert_eq!(result.node_did, rig.node.did());
        // The node bound this key, through the host, with the token the
        // operator's machine never saw.
        assert_eq!(rig.node.administrator(), Some(rig.operator.did()));
        assert!(rig.node.claim_calls.borrow().iter().all(|c| c.had_token));
    }

    /// The flags the host prints for the operator are the flags `stratum connect`
    /// accepts (the other side of this pin is in the client's own tests).
    #[test]
    fn gd42_the_command_the_host_prints_uses_the_flags_connect_has() {
        let rig = rig();
        let ran = host_run(&rig, || {});
        let line = ran
            .out
            .lines()
            .find(|l| l.contains("stratum connect --ssh"))
            .expect("the host prints the command");
        for flag in [
            "--ssh",
            "--expect-node",
            "--admin-port",
            "--gate-port",
            "--exchange",
        ] {
            assert!(line.contains(flag), "{flag} in {line}");
        }
        assert!(ran.out.contains("--expect-config-sha256"), "{}", ran.out);
        assert!(
            ran.out.contains("the configuration hash this claim binds:"),
            "{}",
            ran.out
        );
    }

    #[test]
    fn gd42_the_signed_value_is_written_by_a_rename_and_no_temporary_name_is_left() {
        let rig = rig();
        let bin = tempfile::tempdir().unwrap();
        let ssh = stand_in_ssh(bin.path(), 0);
        let hook = operator_thread(&rig, options_for(&rig, &ssh));
        let ran = host_run(&rig, hook);
        assert!(ran.result.is_ok(), "{:?}", ran.result);
        finished().unwrap();
        let leftovers: Vec<_> = std::fs::read_dir(rig.exchange_dir())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".authorization."))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    /// The hash the host prints is the hash the client derives: an operator who
    /// copies it from the host's screen is signing what the host described.
    #[test]
    fn gd42_the_hash_the_host_prints_is_the_one_the_client_accepts_with_yes() {
        let rig = rig();
        // The host asks for the signature and gets none; its screen is all that is left.
        let ran = host_run(&rig, || {});
        let printed = ran
            .out
            .lines()
            .find_map(|l| l.split("the configuration hash this claim binds: ").nth(1))
            .expect("the host prints the hash")
            .trim()
            .parse::<Sha256Digest>()
            .expect("it is a hash");
        let bin = tempfile::tempdir().unwrap();
        let ssh = stand_in_ssh(bin.path(), 0);
        // The right hash signs (and then waits for a result that is not coming).
        let mut options = options_for(&rig, &ssh);
        options.expect_config_sha256 = Some(printed);
        options.result_wait = Duration::ZERO;
        let signed = session_for(&rig).connect_exchange(&options);
        assert!(matches!(signed, Err(CliError::TimedOut(_))), "{signed:?}");
        assert!(rig.exchange_dir().join(AUTHORIZATION_FILE).exists());
        // One digit off does not.
        std::fs::remove_file(rig.exchange_dir().join(AUTHORIZATION_FILE)).unwrap();
        let mut wrong = options_for(&rig, &ssh);
        let mut text = printed.to_string();
        let last = text.pop().unwrap();
        text.push(if last == '0' { '1' } else { '0' });
        wrong.expect_config_sha256 = Some(text.parse().unwrap());
        let outcome: Outcome = Rc::default();
        *outcome.borrow_mut() = Some(session_for(&rig).connect_exchange(&wrong));
        assert!(refused(&outcome).contains("not the"));
        assert!(!rig.exchange_dir().join(AUTHORIZATION_FILE).exists());
    }

    #[test]
    fn gd42_the_signed_value_is_never_on_a_command_line_and_is_written_by_a_rename() {
        let rig = rig();
        let bin = tempfile::tempdir().unwrap();
        let ssh = stand_in_ssh(bin.path(), 0);
        let hook = operator_thread(&rig, options_for(&rig, &ssh));
        let ran = host_run(&rig, hook);
        assert!(ran.result.is_ok(), "{:?}", ran.result);
        finished().unwrap();
        let log = std::fs::read_to_string(bin.path().join("commands.log")).unwrap();
        assert!(
            !log.contains("Nostr "),
            "the value was on a command line:\n{log}"
        );
        let write = log
            .split("\n--\n")
            .find(|c| c.contains("mktemp"))
            .expect("the write command");
        assert!(write.contains("mv -f"), "{write}");
        assert!(write.contains("umask 077"), "{write}");
    }

    #[test]
    fn gd42_a_yes_without_the_hash_does_not_sign() {
        let rig = rig();
        let bin = tempfile::tempdir().unwrap();
        let ssh = stand_in_ssh(bin.path(), 0);
        let (outcome, hook) = once(&rig, options_for(&rig, &ssh), || {});
        host_run(&rig, hook);
        assert!(refused(&outcome).contains("--yes alone does not sign"));
        assert!(!rig.exchange_dir().join(AUTHORIZATION_FILE).exists());
        assert!(!rig.node.claimed());
    }

    #[test]
    fn gd42_a_hash_that_is_not_the_one_in_the_challenge_does_not_sign() {
        let rig = rig();
        let bin = tempfile::tempdir().unwrap();
        let ssh = stand_in_ssh(bin.path(), 0);
        let mut options = options_for(&rig, &ssh);
        options.expect_config_sha256 = Some(Sha256Digest::of(b"something else"));
        let (outcome, hook) = once(&rig, options, || {});
        host_run(&rig, hook);
        assert!(refused(&outcome).contains("not the"));
        assert!(!rig.exchange_dir().join(AUTHORIZATION_FILE).exists());
    }

    #[test]
    fn gd42_a_challenge_that_is_a_link_or_larger_than_its_bound_is_refused() {
        // A link in place of the file.
        let rig = rig();
        let bin = tempfile::tempdir().unwrap();
        let ssh = stand_in_ssh(bin.path(), 0);
        let dir = rig.exchange_dir();
        let (outcome, hook) = once(&rig, options_for(&rig, &ssh), move || {
            let real = dir.join(CHALLENGE_FILE);
            let moved = dir.join("elsewhere");
            std::fs::rename(&real, &moved).unwrap();
            std::os::unix::fs::symlink(&moved, &real).unwrap();
        });
        host_run(&rig, hook);
        assert!(refused(&outcome).contains("link or not a regular file"));

        // A file over 64 KiB.
        let rig = rig_again();
        let dir = rig.exchange_dir();
        let (outcome, hook) = once(&rig, options_for(&rig, &ssh), move || {
            std::fs::write(dir.join(CHALLENGE_FILE), vec![b' '; 70_000]).unwrap();
        });
        host_run(&rig, hook);
        assert!(refused(&outcome).contains("larger than"));
    }

    fn rig_again() -> Rig {
        rig()
    }

    #[test]
    fn gd42_a_challenge_with_an_unknown_member_or_another_version_is_refused() {
        // Each edit changes exactly one thing: an unknown member alone, a version alone.
        type Edit = fn(&str) -> String;
        let cases: [(&str, Edit, &str); 2] = [
            (
                "unknown member",
                |t| t.replacen('{', "{\"extra\": 1,", 1),
                "not a version 1",
            ),
            (
                "another version",
                |t| t.replacen("\"version\": 1", "\"version\": 2", 1),
                "is version 2",
            ),
        ];
        for (label, edit, expected) in cases {
            let rig = rig();
            let bin = tempfile::tempdir().unwrap();
            let ssh = stand_in_ssh(bin.path(), 0);
            let dir = rig.exchange_dir();
            let (outcome, hook) = once(&rig, options_for(&rig, &ssh), move || {
                let path = dir.join(CHALLENGE_FILE);
                let text = std::fs::read_to_string(&path).unwrap();
                let edited = edit(&text);
                assert_ne!(edited, text, "{label}: the edit changed nothing");
                std::fs::write(&path, edited).unwrap();
            });
            host_run(&rig, hook);
            let text = refused(&outcome);
            assert!(text.contains(expected), "{label}: {text}");
            assert!(
                !rig.exchange_dir().join(AUTHORIZATION_FILE).exists(),
                "{label}"
            );
        }
    }

    #[test]
    fn gd42_every_binding_of_the_challenge_is_checked_before_signing() {
        // Each edit changes one field of challenge.json after the host wrote it.
        type Edit = Box<dyn Fn(&mut ChallengeFile)>;
        let other = NostrSecretKey::from_hex(&"0a".repeat(32)).unwrap().public();
        let cases: Vec<(&str, Edit, &str)> = vec![
            (
                "another claimant",
                Box::new(move |f| f.claimant = other),
                "claimant",
            ),
            (
                "another admin port",
                Box::new(|f| f.admin_port = 9999),
                "admin port",
            ),
            (
                "another url",
                Box::new(|f| f.url = "http://127.0.0.1:9999/api/v1/bootstrap/claim".into()),
                "POST http://127.0.0.1:7470",
            ),
            (
                "another method",
                Box::new(|f| f.method = "PUT".into()),
                "POST http://127.0.0.1:7470",
            ),
            (
                "another instance",
                Box::new(|f| f.instance = "other".into()),
                "another instance",
            ),
            (
                "a later base revision",
                Box::new(|f| f.base_revision = 3),
                "first claim",
            ),
        ];
        for (label, edit, expected) in cases {
            let rig = rig();
            let bin = tempfile::tempdir().unwrap();
            let ssh = stand_in_ssh(bin.path(), 0);
            let dir = rig.exchange_dir();
            let (outcome, hook) = once(&rig, options_for(&rig, &ssh), move || {
                let path = dir.join(CHALLENGE_FILE);
                let mut file = ChallengeFile::from_bytes(&std::fs::read(&path).unwrap()).unwrap();
                edit(&mut file);
                std::fs::write(&path, file.to_bytes()).unwrap();
            });
            host_run(&rig, hook);
            let text = refused(&outcome);
            assert!(text.contains(expected), "{label}: {text}");
            assert!(
                !rig.exchange_dir().join(AUTHORIZATION_FILE).exists(),
                "{label}"
            );
        }
    }

    // ----------------------------------------------------------------- GD42a

    #[test]
    fn gd42a_a_host_that_changes_the_recipient_in_the_challenge_but_not_the_claim_is_refused() {
        let rig = rig();
        let bin = tempfile::tempdir().unwrap();
        let ssh = stand_in_ssh(bin.path(), 0);
        let dir = rig.exchange_dir();
        let (outcome, hook) = once(&rig, options_for(&rig, &ssh), move || {
            let path = dir.join(CHALLENGE_FILE);
            let mut file = ChallengeFile::from_bytes(&std::fs::read(&path).unwrap()).unwrap();
            for change in &mut file.changes {
                if change.path() == "backup.age_recipients" {
                    *change = stratum_node_config::Change::new(
                        "backup.age_recipients",
                        vec![common::claim_rig::pq_recipient()],
                    );
                }
            }
            std::fs::write(&path, file.to_bytes()).unwrap();
        });
        host_run(&rig, hook);
        let text = refused(&outcome);
        assert!(
            text.contains("different versions") || text.contains("may be built"),
            "{text}"
        );
        assert!(text.contains("nothing was signed"), "{text}");
        assert!(!rig.exchange_dir().join(AUTHORIZATION_FILE).exists());
    }

    // ----------------------------------------------------------------- GD43a

    #[test]
    fn gd43a_a_host_clock_more_than_thirty_seconds_away_is_refused_with_both_times() {
        // Well clear of the 30 second limit: the host's clock is read by the
        // stand-in ssh and this machine's a moment later, and a second that ticks
        // between the two readings moves a 31 second skew to 30, which is
        // accepted. The boundary itself is tested on the pure comparison.
        for skew in [45, -45, 600] {
            let rig = rig();
            let bin = tempfile::tempdir().unwrap();
            let ssh = stand_in_ssh(bin.path(), skew);
            let (outcome, hook) = once(&rig, options_for(&rig, &ssh), || {});
            host_run(&rig, hook);
            let text = refused(&outcome);
            assert!(text.contains("host's clock reads"), "{skew}: {text}");
            assert!(text.contains("this machine's reads"), "{skew}: {text}");
            assert!(
                !rig.exchange_dir().join(AUTHORIZATION_FILE).exists(),
                "{skew}"
            );
        }
    }

    #[test]
    fn gd43a_a_skew_inside_the_limit_signs() {
        let rig = rig();
        let bin = tempfile::tempdir().unwrap();
        let ssh = stand_in_ssh(bin.path(), 20);
        let hook = operator_thread(&rig, options_for(&rig, &ssh));
        let ran = host_run(&rig, hook);
        assert!(ran.result.is_ok(), "{:?}", ran.result);
        assert!(finished().is_ok());
    }

    // ------------------------------------------------------------------ GD44

    #[test]
    fn gd44_a_challenge_for_another_node_than_expect_node_is_refused_naming_both() {
        let rig = rig();
        let bin = tempfile::tempdir().unwrap();
        let ssh = stand_in_ssh(bin.path(), 0);
        let mut options = options_for(&rig, &ssh);
        let wrong: DidNostr = NostrSecretKey::from_hex(&"0b".repeat(32)).unwrap().public();
        options.expect_node = wrong;
        let (outcome, hook) = once(&rig, options, || {});
        host_run(&rig, hook);
        let text = refused(&outcome);
        assert!(text.contains(&wrong.to_string()), "{text}");
        assert!(text.contains(&rig.node.did().to_string()), "{text}");
        assert!(!rig.exchange_dir().join(AUTHORIZATION_FILE).exists());
    }

    #[test]
    fn gd44_a_result_for_another_administrator_is_not_reported_as_done() {
        // The host's result file is output the operator's login could replace.
        let rig = rig();
        let bin = tempfile::tempdir().unwrap();
        let ssh = stand_in_ssh(bin.path(), 0);
        let hook = operator_thread(&rig, options_for(&rig, &ssh));
        let dir = rig.exchange_dir();
        let ran = host_run(&rig, hook);
        assert!(ran.result.is_ok());
        let mut forged = finished().unwrap();
        forged.administrator = NostrSecretKey::from_hex(&"0c".repeat(32)).unwrap().public();
        std::fs::write(dir.join("result.json"), forged.to_bytes()).unwrap();
        // A second run of the exchange reads the forged file and refuses it.
        let outcome = Outcome::default();
        let mut options = options_for(&rig, &ssh);
        options.result_wait = Duration::from_secs(5);
        options.expect_config_sha256 = Some(shown_hash(&challenge_in(&rig)));
        // The challenge is the claimed one; it still checks, and the result does not.
        *outcome.borrow_mut() = Some(session_for(&rig).connect_exchange(&options));
        let text = refused(&outcome);
        assert!(text.contains("administrator"), "{text}");
    }

    #[test]
    fn gd44_a_result_for_another_node_is_not_reported_as_done() {
        // The host's result file is output the operator's login could replace.
        let rig = rig();
        let bin = tempfile::tempdir().unwrap();
        let ssh = stand_in_ssh(bin.path(), 0);
        let hook = operator_thread(&rig, options_for(&rig, &ssh));
        let dir = rig.exchange_dir();
        let ran = host_run(&rig, hook);
        assert!(ran.result.is_ok());
        let mut forged = finished().unwrap();
        forged.node_did = NostrSecretKey::from_hex(&"0c".repeat(32)).unwrap().public();
        std::fs::write(dir.join("result.json"), forged.to_bytes()).unwrap();
        // A second run of the exchange reads the forged file and refuses it.
        let outcome = Outcome::default();
        let mut options = options_for(&rig, &ssh);
        options.result_wait = Duration::from_secs(5);
        options.expect_config_sha256 = Some(shown_hash(&challenge_in(&rig)));
        // The challenge is the claimed one; it still checks, and the result does not.
        *outcome.borrow_mut() = Some(session_for(&rig).connect_exchange(&options));
        let text = refused(&outcome);
        assert!(text.contains("names node"), "{text}");
    }
}
