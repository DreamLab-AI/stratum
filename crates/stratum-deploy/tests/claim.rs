//! The host half of the split claim: rows GD40 to GD46 of
//! `docs/expectations/guided-deployment.md`, each test named for its row.
//!
//! The node is the real store and the real request verifier behind the
//! `NodeApi` seam; the operator is a stand-in that checks and signs with the
//! client library, as `stratum connect` will. Nothing here has run on a host.
mod common;

#[cfg(test)]
mod claim_tests {
    use super::common;

    use std::os::unix::fs::{symlink, MetadataExt};
    use std::rc::Rc;

    use common::claim_rig::{all_files, contains, rig, ClaimCall, Rig, TOKEN};
    use stratum_deploy::claim::{verify_signed_claim, Refusal, SAVED_REQUEST};
    use stratum_deploy::exec::Command;
    use stratum_deploy::facts::Facts;
    use stratum_deploy::node::NodeApi as _;
    use stratum_node_config::exchange::{
        ChallengeFile, ResultFile, AUTHORIZATION_FILE, CHALLENGE_FILE, RESULT_FILE,
    };
    use stratum_node_config::Change;
    use stratum_node_core::{
        ChallengeId, ClaimBody, ClaimFields, NostrSecretKey, Revision, Sha256Digest, UnixTime,
    };

    fn other_key() -> NostrSecretKey {
        NostrSecretKey::from_hex(&"09".repeat(32)).unwrap()
    }

    fn commands(rig: &Rig) -> Vec<String> {
        rig.host.log().iter().map(Command::display).collect()
    }

    fn ran_ok(rig: &Rig) -> common::claim_rig::Ran {
        let ran = rig.run();
        assert!(ran.result.is_ok(), "{:?}\n{}", ran.result, ran.out);
        ran
    }

    // ------------------------------------------------------------------ GD40

    #[test]
    fn gd40_the_challenge_is_requested_for_the_operator_with_the_three_initial_values() {
        let rig = rig();
        ran_ok(&rig);
        let file = rig
            .operator
            .challenge()
            .expect("challenge.json is in the exchange directory");
        assert_eq!(file.claimant, rig.operator.did());
        assert_eq!(file.node, rig.node.did());
        assert_eq!(file.method, "POST");
        assert_eq!(file.url, "http://127.0.0.1:7470/api/v1/bootstrap/claim");
        assert_eq!(file.base_revision, 0);
        let paths: Vec<&str> = file
            .changes
            .iter()
            .map(stratum_node_config::Change::path)
            .collect();
        assert_eq!(
            paths,
            [
                "node.name",
                "node.canonical_origin",
                "backup.age_recipients"
            ]
        );
        assert_eq!(file.changes[0].value().as_str(), Some("alpha"));
        assert_eq!(
            file.changes[1].value().as_str(),
            Some("https://stratum.example")
        );
        // The node holds the challenge it issued for those values, and the claim
        // that committed bound this administrator.
        assert_eq!(rig.node.administrator(), Some(rig.operator.did()));
        assert_eq!(rig.node.challenge_requests.get(), 1);
    }

    #[test]
    fn gd40_a_challenge_the_node_returns_that_does_not_check_is_refused_before_anything_is_written()
    {
        type Tamper = Box<dyn Fn(&mut stratum_deploy::node::Challenge)>;
        let cases: Vec<(&str, Tamper)> = vec![
            (
                "another claim url",
                Box::new(|c| c.url = "http://127.0.0.1:9999/api/v1/bootstrap/claim".into()),
            ),
            ("another method", Box::new(|c| c.method = "PUT".into())),
            (
                "another configuration hash",
                Box::new(|c| {
                    let b = ClaimBody::parse(c.claim_body.as_bytes()).unwrap();
                    let altered = ClaimBody::new(ClaimFields {
                        config_sha256: Sha256Digest::of(b"another configuration"),
                        nonce: b.nonce(),
                        node: b.node(),
                        claimant: b.claimant(),
                        expires_at: b.expires_at(),
                        base_revision: b.base_revision(),
                    });
                    c.claim_body = String::from_utf8(altered.as_bytes().to_vec()).unwrap();
                }),
            ),
            (
                "another node",
                Box::new(|c| {
                    let b = ClaimBody::parse(c.claim_body.as_bytes()).unwrap();
                    let altered = ClaimBody::new(ClaimFields {
                        node: other_key().public(),
                        config_sha256: b.config_sha256(),
                        nonce: b.nonce(),
                        claimant: b.claimant(),
                        expires_at: b.expires_at(),
                        base_revision: b.base_revision(),
                    });
                    c.claim_body = String::from_utf8(altered.as_bytes().to_vec()).unwrap();
                }),
            ),
            (
                "another claimant",
                Box::new(|c| {
                    let b = ClaimBody::parse(c.claim_body.as_bytes()).unwrap();
                    let altered = ClaimBody::new(ClaimFields {
                        claimant: other_key().public(),
                        config_sha256: b.config_sha256(),
                        nonce: b.nonce(),
                        node: b.node(),
                        expires_at: b.expires_at(),
                        base_revision: b.base_revision(),
                    });
                    c.claim_body = String::from_utf8(altered.as_bytes().to_vec()).unwrap();
                }),
            ),
            (
                "a nonce that is not the challenge id",
                Box::new(|c| c.challenge_id = ChallengeId::from_bytes([1; 16])),
            ),
            (
                "an expiry that differs",
                Box::new(|c| c.expires_at = UnixTime::from_secs(c.expires_at.as_secs() + 1)),
            ),
            (
                "a body that is not a claim body",
                Box::new(|c| c.claim_body = "{}".into()),
            ),
            (
                "a revision that is not the seed",
                Box::new(|c| {
                    let b = ClaimBody::parse(c.claim_body.as_bytes()).unwrap();
                    let altered = ClaimBody::new(ClaimFields {
                        base_revision: Revision::new(4),
                        config_sha256: b.config_sha256(),
                        nonce: b.nonce(),
                        node: b.node(),
                        claimant: b.claimant(),
                        expires_at: b.expires_at(),
                    });
                    c.claim_body = String::from_utf8(altered.as_bytes().to_vec()).unwrap();
                }),
            ),
        ];
        for (name, tamper) in cases {
            let rig = rig();
            *rig.node.tamper.borrow_mut() = Some(tamper);
            let ran = rig.run();
            let err = ran.result.expect_err(name);
            assert_eq!(err.exit_code(), 2, "{name}: {}", err.message());
            assert!(
                err.message().contains("challenge is not acceptable"),
                "{name}: {}",
                err.message()
            );
            assert!(
                !rig.exchange_dir().join(CHALLENGE_FILE).exists(),
                "{name}: nothing for the operator"
            );
            assert!(rig.node.claim_calls.borrow().is_empty(), "{name}");
            assert!(!rig.node.claimed(), "{name}");
        }
    }

    #[test]
    fn gd40_the_initial_configuration_is_shown_before_the_challenge_is_asked_for() {
        let rig = rig();
        let ran = ran_ok(&rig);
        let shown = ran
            .out
            .find("the initial configuration this claim binds")
            .unwrap();
        let asked = ran.out.find("Ask the node for a claim challenge").unwrap();
        assert!(shown < asked);
        assert!(
            ran.out.contains("+name = \"alpha\""),
            "the change from the seed is shown: {}",
            ran.out
        );
        assert!(ran.out.contains("https://stratum.example"), "{}", ran.out);
    }

    #[test]
    fn gd40_declining_the_configuration_sends_nothing_to_the_node() {
        let rig = rig();
        let mut person = rig.person(|| ());
        person.no_to = vec!["Ask the node for a claim challenge"];
        let ran = rig.run_with(person);
        assert_eq!(ran.result.unwrap_err().exit_code(), 3);
        assert_eq!(rig.node.challenge_requests.get(), 0);
        assert!(!rig.exchange_dir().exists());
    }

    // ----------------------------------------------------------------- GD40a

    #[test]
    fn gd40a_a_claim_by_another_key_between_the_two_checks_stops_the_flow_with_nothing_sent() {
        let rig = rig();
        let node = Rc::clone(&rig.node);
        let operator = Rc::clone(&rig.operator);
        // The operator signs; then someone holding the token claims the node first.
        let person = rig.person(move || {
            operator.act();
            node.claim_as_other(&other_key());
        });
        let ran = rig.run_with(person);
        let err = ran.result.unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(
            err.message()
                .contains("claimed by someone else and is not the operator's"),
            "{}",
            err.message()
        );
        assert!(
            err.message().contains("node down --volumes"),
            "the commands that start again are printed: {}",
            err.message()
        );
        assert_eq!(rig.node.administrator(), Some(other_key().public()));
        assert!(
            rig.node.claim_calls.borrow().is_empty(),
            "the flow sent no claim"
        );
        let log = commands(&rig);
        assert!(
            !log.iter().any(|c| c.contains(" cp ") || c.contains("down")),
            "the token was never read and none of the printed commands was run: {log:?}"
        );
        assert!(rig.store().read_aux(SAVED_REQUEST).unwrap().is_none());
    }

    #[test]
    fn gd40a_a_node_already_claimed_before_the_challenge_stops_the_flow_before_asking_for_one() {
        let rig = rig();
        // The node was started and recorded, then someone else claimed it.
        rig.host.with(|w| w.node_started = true);
        let mut rec = rig.record();
        rec.set_input("node_did", &rig.node.did().to_string());
        rig.store().save(&rec).unwrap();
        let before = rig.node.challenge_requests.get();
        rig.node.claim_as_other(&other_key());
        let requests_after_attacker = rig.node.challenge_requests.get();
        assert!(requests_after_attacker > before);
        let ran = rig.run();
        let err = ran.result.unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(
            err.message().contains("claimed by someone else"),
            "{}",
            err.message()
        );
        assert_eq!(
            rig.node.challenge_requests.get(),
            requests_after_attacker,
            "no challenge was requested"
        );
        assert!(!rig.exchange_dir().exists());
    }

    #[test]
    fn gd40a_a_node_that_is_already_claimed_when_first_seen_is_not_recorded() {
        let rig = rig();
        rig.host.with(|w| w.node_started = true);
        rig.node.claim_as_other(&other_key());
        let ran = rig.run();
        assert!(ran
            .result
            .unwrap_err()
            .message()
            .contains("claimed by someone else"));
        assert!(
            rig.record().input("node_did").is_none(),
            "an identity seen only after a claim is no pin"
        );
    }

    #[test]
    fn gd40a_a_node_with_another_identity_than_the_recorded_one_is_refused() {
        let rig = rig();
        rig.host.with(|w| w.node_started = true);
        let mut rec = rig.record();
        rec.set_input("node_did", &other_key().public().to_string());
        rig.store().save(&rec).unwrap();
        let err = rig.run().result.unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(
            err.message().contains("the node this flow started"),
            "refused by stage S6, on its own: {}",
            err.message()
        );
        assert_eq!(rig.node.challenge_requests.get(), 0);
    }

    // ------------------------------------------------------------------ GD41

    fn assert_no_token(rig: &Rig, out: &str, what: &str) {
        for sub in ["state", "run"] {
            let dir = rig.tmp.path().join(sub);
            if dir.exists() {
                for (path, bytes) in all_files(&dir) {
                    assert!(
                        !contains(&bytes, TOKEN),
                        "{what}: the token is in {}",
                        path.display()
                    );
                }
            }
        }
        assert!(!out.contains(TOKEN), "{what}: the token is in the output");
        for cmd in rig.host.log() {
            assert!(
                !cmd.args.iter().any(|a| a.contains(TOKEN)),
                "{what}: argv {cmd:?}"
            );
            assert!(
                !cmd.env
                    .iter()
                    .any(|(k, v)| k.contains(TOKEN) || v.contains(TOKEN)),
                "{what}: env"
            );
            assert!(!cmd.display().contains(TOKEN), "{what}: display");
        }
        for debug in [
            format!("{:?}", rig.opts),
            format!("{:?}", rig.copts),
            format!("{:?}", rig.inst),
            format!("{:?}", rig.record()),
        ] {
            assert!(!debug.contains(TOKEN), "{what}: a Debug text");
        }
    }

    #[test]
    fn gd41_the_token_is_found_by_the_search_when_it_is_there_and_so_the_search_means_something() {
        let rig = rig();
        std::fs::create_dir_all(rig.state_dir()).unwrap();
        std::fs::write(rig.state_dir().join("planted"), format!("x {TOKEN} y")).unwrap();
        let found = all_files(&rig.state_dir())
            .iter()
            .any(|(_, b)| contains(b, TOKEN));
        assert!(found, "the scanner finds a planted token");
    }

    #[test]
    fn gd41_the_token_is_in_no_file_no_argument_no_environment_no_output_and_no_debug_text() {
        let rig = rig();
        let ran = ran_ok(&rig);
        // The token reached the node: that is the one place it is allowed.
        assert_eq!(
            *rig.node.claim_calls.borrow(),
            vec![ClaimCall { had_token: true }]
        );
        assert_no_token(&rig, &ran.out, "happy path");
        // It was read through the secret seam, as the node account, with a pipe.
        let log = commands(&rig);
        let cp: Vec<_> = log.iter().filter(|c| c.contains(" node cp ")).collect();
        assert_eq!(cp.len(), 1, "{log:?}");
        assert!(
            cp[0].ends_with("node:/var/lib/stratum/state/bootstrap-token -"),
            "{}",
            cp[0]
        );
    }

    #[test]
    fn gd41_the_token_is_not_found_anywhere_after_a_lost_response_a_refusal_and_a_failed_read_either(
    ) {
        // A lost response.
        let rig1 = rig();
        rig1.node.drop_answer_after_commit.set(true);
        let ran = rig1.run();
        assert!(ran.result.is_err());
        assert_no_token(&rig1, &ran.out, "lost response");
        let ran = rig1.run();
        assert!(ran.result.is_ok(), "{:?}", ran.result);
        assert_no_token(&rig1, &ran.out, "after the resend");
        // A token file that is not a token: the failure says nothing of its content.
        let rig2 = rig();
        rig2.host
            .with(|w| w.token = Some("not-a-token SECRETISH".into()));
        let ran = rig2.run();
        let err = ran.result.unwrap_err();
        assert!(!err.message().contains("SECRETISH"), "{}", err.message());
        assert!(!ran.out.contains("SECRETISH"));
    }

    // ----------------------------------------------------------------- GD41a

    #[test]
    fn gd41a_a_directory_planted_before_the_flow_starts_is_refused_and_left_alone() {
        let rig = rig();
        std::fs::create_dir_all(rig.exchange_dir()).unwrap();
        std::fs::write(rig.exchange_dir().join("planted"), "x").unwrap();
        let ran = rig.run();
        let err = ran.result.unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(
            err.message().contains("did not create"),
            "{}",
            err.message()
        );
        assert_eq!(rig.node.challenge_requests.get(), 0);
        let names: Vec<_> = std::fs::read_dir(rig.exchange_dir())
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(names.len(), 1, "{names:?}");
    }

    #[test]
    fn gd41a_the_directory_is_made_by_the_flow_at_mode_0700_and_a_second_run_adopts_only_it() {
        let rig = rig();
        ran_ok(&rig);
        let meta = std::fs::metadata(rig.exchange_dir()).unwrap();
        assert_eq!(meta.mode() & 0o7777, 0o700);
        let again = rig.run();
        assert!(again.result.is_ok());
        // Replace it with a directory the flow did not make: refused, nothing written in it.
        // Moved aside first, so the new directory cannot reuse the old inode.
        let aside = rig.tmp.path().join("run").join("aside");
        std::fs::rename(rig.exchange_dir(), &aside).unwrap();
        std::fs::create_dir(rig.exchange_dir()).unwrap();
        std::fs::set_permissions(
            rig.exchange_dir(),
            std::os::unix::fs::PermissionsExt::from_mode(0o700),
        )
        .unwrap();
        let swapped = rig.run();
        let err = swapped.result.unwrap_err();
        assert_eq!(err.exit_code(), 2, "{}", err.message());
        assert!(
            err.message().contains("not the directory this flow made"),
            "{}",
            err.message()
        );
        assert_eq!(std::fs::read_dir(rig.exchange_dir()).unwrap().count(), 0);
    }

    fn refused_authorization(plant: impl Fn(&Rig) + 'static, expect: &str) {
        let rig = rig();
        let outside = rig.tmp.path().join("outside");
        std::fs::write(&outside, "Nostr SECRET-DO-NOT-ECHO").unwrap();
        let dir = rig.exchange_dir();
        let rig_ref = Rc::new(rig);
        let for_person = Rc::clone(&rig_ref);
        let planted = std::cell::Cell::new(false);
        let mut person = rig_ref.person(move || {
            let _ = &dir;
            if !planted.replace(true) {
                plant(&for_person);
            }
        });
        // If the planted value were accepted or ignored, the flow would wait out
        // the challenge and stop here, and the message check below would fail.
        person.no_to = vec!["Request a new challenge"];
        let ran = rig_ref.run_with(person);
        let err = ran.result.unwrap_err();
        assert!(err.message().contains(expect), "{}", err.message());
        assert!(
            !err.message().contains("SECRET-DO-NOT-ECHO")
                && !ran.out.contains("SECRET-DO-NOT-ECHO")
        );
        assert_eq!(
            std::fs::read_to_string(&outside).unwrap(),
            "Nostr SECRET-DO-NOT-ECHO",
            "the target is untouched"
        );
        assert!(rig_ref.node.claim_calls.borrow().is_empty());
    }

    #[test]
    fn gd41a_a_symbolic_link_for_the_authorization_is_refused_and_not_followed() {
        refused_authorization(
            |rig| {
                symlink(
                    rig.tmp.path().join("outside"),
                    rig.exchange_dir().join(AUTHORIZATION_FILE),
                )
                .unwrap();
            },
            "symbolic link",
        );
    }

    #[test]
    fn gd41a_a_hard_link_for_the_authorization_is_refused() {
        refused_authorization(
            |rig| {
                std::fs::hard_link(
                    rig.tmp.path().join("outside"),
                    rig.exchange_dir().join(AUTHORIZATION_FILE),
                )
                .unwrap();
            },
            "hard link",
        );
    }

    #[test]
    fn gd41a_an_oversize_authorization_is_refused() {
        refused_authorization(
            |rig| {
                std::fs::write(
                    rig.exchange_dir().join(AUTHORIZATION_FILE),
                    vec![b'a'; 5000],
                )
                .unwrap();
            },
            "larger than 4 KiB",
        );
    }

    // ------------------------------------------------------------------ GD43

    fn claim_body(rig: &Rig) -> (ClaimBody, String) {
        let file = rig.operator.challenge().unwrap();
        (
            ClaimBody::parse(file.claim_body.as_bytes()).unwrap(),
            file.url,
        )
    }

    /// Runs the flow until the challenge exists, then stops (input ends).
    fn until_challenge(rig: &Rig) -> (ClaimBody, String) {
        let mut person = rig.person(|| ());
        person.eof_after = Some(0);
        let ran = rig.run_with(person);
        assert_eq!(ran.result.unwrap_err().exit_code(), 3, "{}", ran.out);
        claim_body(rig)
    }

    fn verdict(
        rig: &Rig,
        auth: &str,
        url: &str,
        body: &ClaimBody,
        now: u64,
    ) -> Result<(), Refusal> {
        verify_signed_claim(
            auth,
            url,
            body,
            &rig.node.did(),
            &rig.operator.did(),
            UnixTime::from_secs(now),
        )
    }

    #[test]
    fn gd43_a_value_that_is_exactly_the_request_by_the_operator_is_accepted() {
        let rig = rig();
        let (body, url) = until_challenge(&rig);
        let now = rig.host.now_unix();
        let auth = rig.operator.sign_at(now, &rig.operator.key);
        assert_eq!(verdict(&rig, &auth, &url, &body, now), Ok(()));
    }

    #[test]
    fn gd43_every_other_value_is_refused_and_names_the_reason() {
        let rig = rig();
        let (body, url) = until_challenge(&rig);
        let now = rig.host.now_unix();
        let good = rig.operator.sign_at(now, &rig.operator.key);

        // Another key.
        let other = rig.operator.sign_at(now, &other_key());
        assert_eq!(
            verdict(&rig, &other, &url, &body, now),
            Err(Refusal::WrongSigner)
        );
        // Another body: signed over a claim body that is not the one the host wrote.
        let b = &body;
        let altered = ClaimBody::new(ClaimFields {
            config_sha256: Sha256Digest::of(b"x"),
            nonce: b.nonce(),
            node: b.node(),
            claimant: b.claimant(),
            expires_at: b.expires_at(),
            base_revision: b.base_revision(),
        });
        let over_other_body = rig
            .operator
            .key
            .sign_request(
                &stratum_node_core::ExpectedRequest::new("POST", &url, Some(altered.as_bytes())),
                UnixTime::from_secs(now),
                &[3; 32],
            )
            .unwrap();
        assert!(matches!(
            verdict(&rig, &over_other_body, &url, &body, now),
            Err(Refusal::Invalid(_))
        ));
        // Another URL.
        let over_other_url = rig
            .operator
            .key
            .sign_request(
                &stratum_node_core::ExpectedRequest::new(
                    "POST",
                    "http://127.0.0.1:1/api/v1/bootstrap/claim",
                    Some(body.as_bytes()),
                ),
                UnixTime::from_secs(now),
                &[3; 32],
            )
            .unwrap();
        assert!(matches!(
            verdict(&rig, &over_other_url, &url, &body, now),
            Err(Refusal::Invalid(_))
        ));
        // Another method.
        let over_other_method = rig
            .operator
            .key
            .sign_request(
                &stratum_node_core::ExpectedRequest::new("PUT", &url, Some(body.as_bytes())),
                UnixTime::from_secs(now),
                &[3; 32],
            )
            .unwrap();
        assert!(matches!(
            verdict(&rig, &over_other_method, &url, &body, now),
            Err(Refusal::Invalid(_))
        ));
        // A truncated value, and values that are not a header at all.
        assert!(matches!(
            verdict(&rig, &good[..good.len() / 2], &url, &body, now),
            Err(Refusal::Invalid(_))
        ));
        assert!(matches!(
            verdict(&rig, "Nostr ", &url, &body, now),
            Err(Refusal::Invalid(_))
        ));
        assert!(matches!(
            verdict(&rig, "", &url, &body, now),
            Err(Refusal::Invalid(_))
        ));
        // Older than the 60 second window, and from the future.
        assert_eq!(
            verdict(&rig, &good, &url, &body, now + 61),
            Err(Refusal::Stale)
        );
        assert_eq!(
            verdict(&rig, &good, &url, &body, now - 61),
            Err(Refusal::Stale)
        );
        assert_eq!(
            verdict(&rig, &good, &url, &body, now + 60),
            Ok(()),
            "the edge of the window is inside it"
        );
        // An expired challenge, signed fresh enough.
        let late = body.expires_at().as_secs() + 1;
        let fresh_late = rig.operator.sign_at(late, &rig.operator.key);
        assert_eq!(
            verdict(&rig, &fresh_late, &url, &body, late),
            Err(Refusal::Expired)
        );
    }

    #[test]
    fn gd43_a_value_by_another_key_is_never_sent_and_the_right_one_then_is() {
        let rig = rig();
        let operator = Rc::clone(&rig.operator);
        let calls = Rc::new(std::cell::Cell::new(0));
        let c2 = Rc::clone(&calls);
        let person = rig.person(move || {
            c2.set(c2.get() + 1);
            if c2.get() == 1 {
                let now = operator.host.now_unix();
                operator.write(&operator.sign_at(now, &other_key()));
            } else {
                operator.act();
            }
        });
        let ran = rig.run_with(person);
        assert!(ran.result.is_ok(), "{:?}\n{}", ran.result, ran.out);
        assert!(
            ran.out
                .contains("signed by another key than the operator's"),
            "{}",
            ran.out
        );
        assert_eq!(
            rig.node.claim_calls.borrow().len(),
            1,
            "the wrong value was never sent"
        );
        assert_eq!(rig.node.administrator(), Some(rig.operator.did()));
    }

    #[test]
    fn gd43_a_value_older_than_the_window_prompts_for_a_fresh_signature_and_is_not_sent() {
        let rig = rig();
        let operator = Rc::clone(&rig.operator);
        let host = rig.host.clone();
        let calls = Rc::new(std::cell::Cell::new(0));
        let c2 = Rc::clone(&calls);
        let person = rig.person(move || {
            c2.set(c2.get() + 1);
            if c2.get() == 1 {
                // Signed now, but it arrives 61 seconds later.
                operator.write(&operator.sign_at(host.now_unix(), &operator.key));
                host.sleep_secs(61);
            } else {
                operator.write(&operator.sign_at(host.now_unix(), &operator.key));
            }
        });
        let ran = rig.run_with(person);
        assert!(ran.result.is_ok(), "{:?}\n{}", ran.result, ran.out);
        assert!(ran.out.contains("older than the 60 second"), "{}", ran.out);
        assert!(
            ran.out.contains("waiting for a fresh signature"),
            "{}",
            ran.out
        );
        assert_eq!(rig.node.claim_calls.borrow().len(), 1);
    }

    /// A person who pastes the Authorization value in answer to the prompt.
    struct Paster {
        operator: Rc<common::claim_rig::Operator>,
        n: usize,
    }
    impl stratum_deploy::ui::Prompter for Paster {
        fn is_terminal(&self) -> bool {
            true
        }
        fn read_line(&mut self, q: &str) -> std::io::Result<Option<String>> {
            if q.contains("press Enter") {
                self.n += 1;
                let good = self.operator.sign().unwrap();
                return Ok(Some(if self.n == 1 {
                    good[..good.len() - 40].to_owned()
                } else {
                    good
                }));
            }
            Ok(Some("yes".into()))
        }
    }

    #[test]
    fn gd43_a_truncated_pasted_value_is_refused_and_a_pasted_good_one_is_accepted() {
        let rig = rig();
        let operator = Rc::clone(&rig.operator);
        let _serial = common::one_flow_at_a_time();
        let mut out = Vec::new();
        let mut exec = rig.host.clone();
        let mut paster = Paster { operator, n: 0 };
        let result = {
            let mut ui = stratum_deploy::ui::Ui::new(&mut out, &mut paster);
            stratum_deploy::claim::run(
                &rig.host,
                &mut exec,
                rig.node.as_ref(),
                &mut ui,
                &rig.store(),
                &rig.opts,
                &rig.copts,
                &rig.inst,
            )
        };
        assert!(
            result.is_ok(),
            "{result:?}\n{}",
            String::from_utf8_lossy(&out)
        );
        assert!(String::from_utf8_lossy(&out).contains("refused, and not sent"));
        assert_eq!(rig.node.claim_calls.borrow().len(), 1);
    }

    #[test]
    fn gd43_an_expired_challenge_is_never_signed_through_and_a_new_one_is_asked_for_only_when_you_say_so(
    ) {
        let rig = rig();
        let host = rig.host.clone();
        let mut person = rig.person(move || host.sleep_secs(400));
        person.no_to = vec!["Request a new challenge"];
        let ran = rig.run_with(person);
        assert_eq!(ran.result.unwrap_err().exit_code(), 3);
        assert!(ran.out.contains("the challenge expired"), "{}", ran.out);
        assert_eq!(rig.node.challenge_requests.get(), 1);
        assert!(rig.node.claim_calls.borrow().is_empty());
    }

    #[test]
    fn gd43_after_an_expiry_a_new_challenge_replaces_the_files_and_the_claim_goes_through() {
        let rig = rig();
        let host = rig.host.clone();
        let operator = Rc::clone(&rig.operator);
        let n = Rc::new(std::cell::Cell::new(0));
        let n2 = Rc::clone(&n);
        let person = rig.person(move || {
            n2.set(n2.get() + 1);
            if n2.get() == 1 {
                host.sleep_secs(400);
            } else {
                operator.write(&operator.sign_at(host.now_unix(), &operator.key));
            }
        });
        let ran = rig.run_with(person);
        assert!(ran.result.is_ok(), "{:?}\n{}", ran.result, ran.out);
        assert_eq!(rig.node.challenge_requests.get(), 2);
        assert!(rig.exchange_dir().join(CHALLENGE_FILE).exists());
    }

    // ----------------------------------------------------------------- GD43b

    #[test]
    fn gd43b_too_many_challenges_is_not_retried_on_its_own() {
        let rig = rig();
        rig.node.cap.set(1);
        rig.node.challenge(&other_key().public(), 0, &[]).unwrap();
        let mut person = rig.person(|| ());
        person.no_to = vec!["Wait for the oldest challenge", "Request a new challenge"];
        let ran = rig.run_with(person);
        assert_eq!(ran.result.unwrap_err().exit_code(), 3);
        assert_eq!(
            rig.node.challenge_requests.get(),
            2,
            "the pre-fill and exactly one attempt"
        );
        assert!(
            ran.out
                .contains("Something else on this host is requesting challenges"),
            "{}",
            ran.out
        );
        assert!(
            ran.out
                .contains("ss -tnp state established '( sport = :7470 )'"),
            "{}",
            ran.out
        );
    }

    #[test]
    fn gd43b_one_retry_is_offered_after_the_oldest_challenge_has_expired() {
        let rig = rig();
        rig.node.cap.set(1);
        rig.node.challenge(&other_key().public(), 0, &[]).unwrap();
        let before = rig.host.now_unix();
        let ran = rig.run();
        assert!(ran.result.is_ok(), "{:?}\n{}", ran.result, ran.out);
        assert!(
            rig.host.now_unix() - before >= 300,
            "the flow waited for the oldest challenge to lapse"
        );
        assert_eq!(
            rig.node.challenge_requests.get(),
            3,
            "the pre-fill, the refused attempt and the one retry"
        );
    }

    #[test]
    fn gd43b_a_second_refusal_after_the_one_retry_stops_the_flow() {
        let rig = rig();
        rig.node.cap.set(1);
        rig.node.challenge(&other_key().public(), 0, &[]).unwrap();
        // Something keeps refilling the cap while the flow waits.
        let node = Rc::clone(&rig.node);
        rig.host.with(|w| {
            w.sleep_hook =
                stratum_deploy::testing::Hook(Some(Rc::new(std::cell::RefCell::new(move || {
                    let _ = node.challenge(&other_key().public(), 0, &[]);
                }))));
        });
        let ran = rig.run();
        let err = ran.result.unwrap_err();
        assert!(
            err.message()
                .contains("still has too many outstanding challenges"),
            "{}",
            err.message()
        );
        assert!(rig.node.claim_calls.borrow().is_empty());
    }

    // ----------------------------------------------------------------- GD43c

    #[test]
    fn gd43c_after_a_lost_response_the_saved_request_is_resent_and_the_stored_answer_shown() {
        let rig = rig();
        rig.node.drop_answer_after_commit.set(true);
        let first = rig.run();
        let err = first.result.unwrap_err();
        assert!(
            err.message().contains("no answer to the claim"),
            "{}",
            err.message()
        );
        assert!(
            rig.node.claimed(),
            "the node committed the claim and lost the answer"
        );
        // The saved request: in the root-only state directory, mode 0600, no token.
        let saved = rig.state_dir().join(SAVED_REQUEST);
        let meta = std::fs::metadata(&saved).unwrap();
        assert_eq!(meta.mode() & 0o777, 0o600);
        let text = std::fs::read_to_string(&saved).unwrap();
        assert!(!text.contains(TOKEN));
        assert!(
            text.contains("\"url\"")
                && text.contains("\"authorization\"")
                && text.contains("\"claim_body\"")
        );
        // The token is gone from the node's volume: only a resend can finish this.
        assert!(rig.host.0.borrow().token.is_none());
        let second = rig.run();
        assert!(second.result.is_ok(), "{:?}\n{}", second.result, second.out);
        assert!(second
            .out
            .contains("resending the saved claim request, byte for byte, without the token"));
        assert!(
            second.out.contains("administrator:"),
            "the stored answer is shown: {}",
            second.out
        );
        assert_eq!(
            *rig.node.claim_calls.borrow(),
            vec![
                ClaimCall { had_token: true },
                ClaimCall { had_token: false }
            ]
        );
        assert!(
            !saved.exists(),
            "the saved request is removed once the result is known"
        );
        assert!(rig.exchange_dir().join(RESULT_FILE).exists());
    }

    #[test]
    fn gd43c_a_request_that_never_reached_the_node_is_refused_on_resend_and_a_fresh_run_then_claims(
    ) {
        let rig = rig();
        rig.node.lose_request.set(true);
        assert!(rig.run().result.is_err());
        assert!(rig.state_dir().join(SAVED_REQUEST).exists());
        assert!(!rig.node.claimed());
        // The resend carries no token, so a node that never saw the claim refuses it.
        let second = rig.run();
        let err = second.result.unwrap_err();
        assert!(
            err.message().contains("node never stored this claim"),
            "{}",
            err.message()
        );
        assert!(
            !rig.state_dir().join(SAVED_REQUEST).exists(),
            "a refusal is an answer: the saved request is removed"
        );
        let third = rig.run();
        assert!(third.result.is_ok(), "{:?}\n{}", third.result, third.out);
        assert_eq!(
            *rig.node.claim_calls.borrow(),
            vec![
                ClaimCall { had_token: true },
                ClaimCall { had_token: false },
                ClaimCall { had_token: true }
            ]
        );
    }

    // ----------------------------------------------------------------- GD44a

    #[test]
    fn gd44a_the_flow_says_there_is_no_rebind_before_it_asks_for_the_operators_key() {
        use common::{host, options};
        let tmp = tempfile::tempdir().unwrap();
        let h = host(tmp.path());
        let mut opts = options();
        opts.operator = None;
        let run = common::run_with(
            &h,
            tmp.path(),
            &opts,
            stratum_deploy::testing::ScriptedPrompter::terminal(&["yes", "yes", "did:nostr:00"]),
        );
        let said = run
            .out
            .find("The operator seat cannot be moved to another key")
            .expect("the warning is shown");
        let asked = run
            .out
            .find("Your public key (a did:nostr: DID or an npub1...):")
            .expect("the key is asked for");
        assert!(said < asked, "{}", run.out);
    }

    // ----------------------------------------------------------------- GD44b

    #[test]
    fn gd44b_result_json_holds_the_answer_and_is_what_the_host_wrote() {
        let rig = rig();
        ran_ok(&rig);
        let bytes = std::fs::read(rig.exchange_dir().join(RESULT_FILE)).unwrap();
        let result = ResultFile::from_bytes(&bytes).unwrap();
        assert_eq!(result.administrator, rig.operator.did());
        assert_eq!(result.node_did, rig.node.did());
        assert_eq!(result.revision, 1);
        // The host's own record, which the operator cannot edit, says the same.
        let rec = rig.record();
        assert_eq!(
            rec.input("claimed_by"),
            Some(rig.operator.did().to_string().as_str())
        );
        assert_eq!(rec.input("claim_revision"), Some("1"));
        // The spent signature is removed, and the challenge file is still the public one.
        assert!(!rig.exchange_dir().join(AUTHORIZATION_FILE).exists());
        assert!(ChallengeFile::from_bytes(
            &std::fs::read(rig.exchange_dir().join(CHALLENGE_FILE)).unwrap()
        )
        .is_ok());
    }

    #[test]
    fn gd44b_a_claim_made_but_a_result_file_lost_is_written_again_without_a_new_claim() {
        let rig = rig();
        ran_ok(&rig);
        std::fs::remove_file(rig.exchange_dir().join(RESULT_FILE)).unwrap();
        let ran = rig.run();
        assert!(ran.result.is_ok(), "{:?}\n{}", ran.result, ran.out);
        assert!(rig.exchange_dir().join(RESULT_FILE).exists());
        assert_eq!(rig.node.claim_calls.borrow().len(), 1, "no second claim");
        assert_eq!(rig.node.challenge_requests.get(), 1);
    }

    // ------------------------------------------------------------------ GD45

    #[test]
    fn gd45_the_signers_recipients_are_set_to_the_backup_recipient_and_only_once() {
        let rig = rig();
        ran_ok(&rig);
        assert_eq!(
            rig.host.0.borrow().signer_recipients,
            vec![rig.recipient.clone()]
        );
        let sets = |rig: &Rig| {
            commands(rig)
                .iter()
                .filter(|c| c.contains("recipients --keys /keys set"))
                .count()
        };
        assert_eq!(sets(&rig), 1);
        let again = rig.run();
        assert!(again.result.is_ok());
        assert_eq!(sets(&rig), 1, "already present: nothing is set again");
        assert!(
            again.out.contains("already present, nothing changed"),
            "{}",
            again.out
        );
    }

    #[test]
    fn gd45_reading_the_signers_list_starts_a_container_so_no_check_and_no_dry_run_does_it() {
        let mut rig = rig();
        let ran = rig.dry();
        assert!(ran.result.is_ok(), "{:?}\n{}", ran.result, ran.out);
        let log = commands(&rig);
        assert!(
            !log.iter().any(|c| c.contains(" node run ")),
            "a dry run starts no one-off container: {log:?}"
        );
        let real = ran_ok(&rig);
        assert!(real.out.contains("cannot be checked"), "{}", real.out);
        let one_offs: Vec<_> = rig
            .host
            .log()
            .into_iter()
            .filter(|c| c.args.iter().any(|a| a == "run"))
            .collect();
        assert_ne!(
            one_offs.len(),
            0,
            "the real run started the one-off container"
        );
        assert!(
            one_offs.iter().all(|c| c.mutates),
            "every one-off container is marked as a change"
        );
    }

    #[test]
    fn gd45_the_recipient_is_the_one_the_claim_configured() {
        let rig = rig();
        ran_ok(&rig);
        let file = rig.operator.challenge().unwrap();
        let configured = file
            .changes
            .iter()
            .find(|c| c.path() == "backup.age_recipients")
            .unwrap();
        assert_eq!(
            serde_json::to_value(configured.value()).unwrap(),
            serde_json::json!([rig.recipient])
        );
        assert_eq!(
            rig.host.0.borrow().signer_recipients,
            vec![rig.recipient.clone()]
        );
    }

    #[test]
    fn gd45_a_signer_that_holds_another_recipient_is_shown_as_not_matching_and_set() {
        let rig = rig();
        rig.host
            .with(|w| w.signer_recipients = vec!["age1pq1other".into()]);
        let ran = ran_ok(&rig);
        assert!(
            ran.out.contains("is now the backup recipient: set"),
            "{}",
            ran.out
        );
        assert_eq!(
            rig.host.0.borrow().signer_recipients,
            vec![rig.recipient.clone()]
        );
    }

    // ------------------------------------------------------------------ GD46

    #[test]
    fn gd46_the_origin_is_fixed_when_the_first_member_joins_and_the_flow_says_so() {
        let rig = rig();
        let ran = ran_ok(&rig);
        assert!(
            ran.out
                .contains("the canonical origin is fixed when the first member joins"),
            "{}",
            ran.out
        );
    }

    #[test]
    fn gd46_the_node_is_restarted_after_the_claim_and_the_flow_waits_for_the_pod_server() {
        let rig = rig();
        ran_ok(&rig);
        assert_eq!(rig.host.0.borrow().node_restarts, 1);
        let log = commands(&rig);
        let restart = log
            .iter()
            .position(|c| c.ends_with("node restart node"))
            .unwrap();
        let claimed = log.iter().position(|c| c.contains(" node cp ")).unwrap();
        assert!(restart > claimed, "the restart follows the claim");
        // And a second run finds the pod server reachable and restarts nothing.
        assert!(rig.run().result.is_ok());
        assert_eq!(rig.host.0.borrow().node_restarts, 1);
    }

    #[test]
    fn gd46_a_pod_server_that_never_answers_fails_the_stage_after_waiting() {
        let rig = rig();
        rig.node.pod_never.set(true);
        let before = rig.host.now_unix();
        let ran = rig.run();
        let err = ran.result.unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert!(
            err.message()
                .contains("did not reach the state this stage waits for"),
            "{}",
            err.message()
        );
        assert!(rig.host.now_unix() - before >= 120, "it waited");
        assert!(
            rig.node.claimed(),
            "the claim itself was done before the restart stage"
        );
    }

    #[test]
    fn gd46_with_no_origin_there_is_no_warning_and_no_restart() {
        let mut rig = rig();
        rig.copts.canonical_origin = None;
        let ran = ran_ok(&rig);
        assert!(!ran.out.contains("fixed when the first member joins"));
        assert_eq!(rig.host.0.borrow().node_restarts, 0);
    }

    // ----------------------------------------------------------- the whole flow

    #[test]
    fn a_dry_run_requests_no_challenge_reads_no_token_makes_no_directory_and_writes_nothing() {
        let mut rig = rig();
        let state_before = std::fs::read(rig.store().path()).unwrap();
        let ran = rig.dry();
        assert!(ran.result.is_ok(), "{:?}\n{}", ran.result, ran.out);
        assert_eq!(rig.node.challenge_requests.get(), 0);
        assert!(rig.node.claim_calls.borrow().is_empty());
        assert!(!rig.exchange_dir().exists());
        assert!(
            !rig.exchange_dir().parent().unwrap().exists(),
            "not even the base"
        );
        assert_eq!(
            std::fs::read(rig.store().path()).unwrap(),
            state_before,
            "the state file is not touched"
        );
        assert!(
            rig.host.mutations().is_empty(),
            "no command that changes the host ran"
        );
        let log = commands(&rig);
        assert!(
            !log.iter().any(|c| c.contains(" node cp ")),
            "the token was not read: {log:?}"
        );
        assert!(
            ran.out
                .contains("node cp node:/var/lib/stratum/state/bootstrap-token -"),
            "the plan shows the command"
        );
        assert!(!rig.state_dir().join(SAVED_REQUEST).exists());
        assert!(
            !log.iter().any(|c| c.contains(" node run ")),
            "no one-off container was started: {log:?}"
        );
    }

    #[test]
    fn an_interrupted_flow_resumes_with_the_challenge_it_already_has() {
        let rig = rig();
        let mut person = rig.person(|| ());
        person.eof_after = Some(0);
        let first = rig.run_with(person);
        assert_eq!(first.result.unwrap_err().exit_code(), 3);
        assert_eq!(rig.node.challenge_requests.get(), 1);
        let second = rig.run();
        assert!(second.result.is_ok(), "{:?}\n{}", second.result, second.out);
        assert!(
            second
                .out
                .contains("the challenge issued earlier is still valid; written again from the host's own copy"),
            "{}",
            second.out
        );
        assert_eq!(
            rig.node.challenge_requests.get(),
            1,
            "no second challenge was requested"
        );
        assert!(second.out.contains("already present (made by this flow)"));
    }

    #[test]
    fn a_flow_that_is_done_says_already_done_for_every_stage_and_changes_nothing() {
        let rig = rig();
        ran_ok(&rig);
        // Reading the signer's list is a one-off container, marked as a change, but it
        // changes nothing; every other change is counted.
        let changes = |rig: &Rig| {
            rig.host
                .mutations()
                .iter()
                .filter(|c| !c.args.iter().any(|a| a == "show"))
                .count()
        };
        let mutations = changes(&rig);
        let again = rig.run();
        assert!(again.result.is_ok());
        assert_eq!(
            again.out.matches("already done").count(),
            3,
            "{}",
            again.out
        );
        assert!(
            again.out.contains("cannot be checked"),
            "the signer's list cannot be read by a check: {}",
            again.out
        );
        assert_eq!(changes(&rig), mutations, "a second run changes nothing");
        assert_eq!(rig.node.claim_calls.borrow().len(), 1);
    }

    #[test]
    fn a_name_or_origin_that_is_not_acceptable_is_refused_before_anything_runs() {
        let mut rig = rig();
        rig.copts.canonical_origin = Some("http://stratum.example".into());
        assert_eq!(rig.run().result.unwrap_err().exit_code(), 2);
        rig.copts.canonical_origin = None;
        rig.copts.node_name = Some("two words".into());
        assert_eq!(rig.run().result.unwrap_err().exit_code(), 2);
        assert!(rig.host.log().is_empty(), "nothing ran");
    }

    // ------------------------------------------------------- review findings

    #[test]
    fn gd43_a_challenge_file_planted_in_the_operators_directory_is_never_used() {
        let rig = rig();
        let _ = until_challenge(&rig);
        let original = std::fs::read(rig.exchange_dir().join(CHALLENGE_FILE)).unwrap();
        let host_file = ChallengeFile::from_bytes(&original).unwrap();
        // The operator's own login owns the directory. It asks the node, which
        // issues challenges to anyone while unclaimed, for a challenge for the
        // operator's DID with another recipient, and writes it as challenge.json
        // beside the host's own change list.
        let evil_changes = vec![Change::new(
            "backup.age_recipients",
            vec![common::claim_rig::pq_recipient()],
        )];
        let evil = rig
            .node
            .challenge(&rig.operator.did(), 0, &evil_changes)
            .unwrap();
        let planted = ChallengeFile {
            claim_body: evil.claim_body.clone(),
            challenge_id: evil.challenge_id,
            expires_at: evil.expires_at,
            ..host_file.clone()
        };
        std::fs::write(rig.exchange_dir().join(CHALLENGE_FILE), planted.to_bytes()).unwrap();
        let ran = rig.run();
        assert!(ran.result.is_ok(), "{:?}\n{}", ran.result, ran.out);
        // The host wrote its own copy back and the operator signed that.
        let after = ChallengeFile::from_bytes(
            &std::fs::read(rig.exchange_dir().join(CHALLENGE_FILE)).unwrap(),
        )
        .unwrap();
        assert_eq!(after.claim_body, host_file.claim_body);
        assert_ne!(after.claim_body, evil.claim_body);
        // And the configuration the node committed is the host's, not the planted one.
        let committed = rig
            .node
            .store
            .borrow()
            .config_text(Revision::new(1))
            .unwrap()
            .unwrap();
        let wanted = stratum_node_config::preview(
            &stratum_node_config::schema().seed_text(),
            &host_file.changes,
        )
        .unwrap();
        assert_eq!(committed, wanted.text());
        assert_eq!(
            rig.node.challenge_requests.get(),
            2,
            "the host asked once; the planted one was the attacker's"
        );
    }

    fn reboot(rig: &Rig) {
        // `/run` is cleared at boot: the exchange directory and its base are gone.
        std::fs::remove_dir_all(rig.tmp.path().join("run")).unwrap();
    }

    #[test]
    fn gd41a_a_reboot_before_the_signature_arrives_does_not_strand_the_flow() {
        let rig = rig();
        let _ = until_challenge(&rig);
        reboot(&rig);
        let ran = rig.run();
        assert!(ran.result.is_ok(), "{:?}\n{}", ran.result, ran.out);
        assert!(
            ran.out.contains("is gone (/run is cleared at boot)"),
            "{}",
            ran.out
        );
        assert_eq!(
            rig.node.challenge_requests.get(),
            1,
            "the challenge was reused from the host's own copy"
        );
        assert!(rig.exchange_dir().join(RESULT_FILE).exists());
    }

    #[test]
    fn gd43c_a_reboot_after_a_lost_answer_still_lets_the_saved_request_be_resent() {
        let rig = rig();
        rig.node.drop_answer_after_commit.set(true);
        assert!(rig.run().result.is_err());
        reboot(&rig);
        let ran = rig.run();
        assert!(ran.result.is_ok(), "{:?}\n{}", ran.result, ran.out);
        assert_eq!(rig.node.claim_calls.borrow().len(), 2);
        assert!(rig.exchange_dir().join(RESULT_FILE).exists());
    }

    #[test]
    fn gd44b_a_reboot_after_the_claim_writes_result_json_into_a_fresh_directory() {
        let rig = rig();
        ran_ok(&rig);
        reboot(&rig);
        let ran = rig.run();
        assert!(ran.result.is_ok(), "{:?}\n{}", ran.result, ran.out);
        assert!(rig.exchange_dir().join(RESULT_FILE).exists());
        assert_eq!(rig.node.claim_calls.borrow().len(), 1, "no second claim");
    }

    #[test]
    fn gd40a_a_degraded_node_that_is_not_claimed_is_never_taken_for_a_claimed_one() {
        // Stage S6 waits for the node to be well, and records it then.
        let rig = rig();
        rig.node.degraded.set(true);
        let node = Rc::clone(&rig.node);
        let sleeps = Rc::new(std::cell::Cell::new(0));
        rig.host.with(|w| {
            w.sleep_hook =
                stratum_deploy::testing::Hook(Some(Rc::new(std::cell::RefCell::new(move || {
                    sleeps.set(sleeps.get() + 1);
                    if sleeps.get() >= 3 {
                        node.degraded.set(false);
                    }
                }))));
        });
        let ran = rig.run();
        assert!(ran.result.is_ok(), "{:?}\n{}", ran.result, ran.out);
        assert!(!ran.out.contains("--volumes"), "{}", ran.out);
        assert_eq!(rig.node.administrator(), Some(rig.operator.did()));
    }

    #[test]
    fn gd40a_a_degraded_node_at_the_claim_stops_the_flow_without_the_start_again_commands() {
        let rig = rig();
        rig.host.with(|w| w.node_started = true);
        let mut rec = rig.record();
        rec.set_input("node_did", &rig.node.did().to_string());
        rig.store().save(&rec).unwrap();
        rig.node.degraded.set(true);
        let ran = rig.run();
        let err = ran.result.unwrap_err();
        assert_eq!(err.exit_code(), 1);
        assert!(err.message().contains("not claimed"), "{}", err.message());
        assert!(!err.message().contains("--volumes") && !ran.out.contains("--volumes"));
        assert_eq!(rig.node.challenge_requests.get(), 0);
    }

    #[test]
    fn gd43c_a_server_error_keeps_the_saved_request_because_it_says_nothing_about_the_claim() {
        let rig = rig();
        rig.node.server_error_once.set(true);
        let err = rig.run().result.unwrap_err();
        assert!(err.message().contains("HTTP 500"), "{}", err.message());
        assert!(rig.state_dir().join(SAVED_REQUEST).exists());
    }

    #[test]
    fn gd43_the_operators_side_is_told_to_write_by_renaming() {
        // The next slice depends on this: the host removes a value it cannot parse.
        assert!(stratum_node_config::exchange::AUTHORIZATION_WRITE_RULE.contains("rename"));
    }
}
