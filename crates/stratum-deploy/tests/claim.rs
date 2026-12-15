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

    use common::claim_rig::{all_files, contains, pq_recipient, rig, ClaimCall, Rig, TOKEN};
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
                .contains("records no claim made by this deployment"),
            "{}",
            err.message()
        );
        assert!(
            !err.message().contains("someone else"),
            "the flow cannot know who administers the node: {}",
            err.message()
        );
        assert!(
            err.message().contains("with your own key"),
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
            err.message()
                .contains("records no claim made by this deployment"),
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
            .contains("records no claim made by this deployment"));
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
            // The two types that do hold it in memory.
            format!(
                "{:?}",
                stratum_deploy::node::Token::from_bytes(zeroize::Zeroizing::new(
                    TOKEN.as_bytes().to_vec()
                ))
                .unwrap()
            ),
            format!(
                "{:?}",
                stratum_deploy::exec::SecretOutcome {
                    code: 0,
                    stdout: zeroize::Zeroizing::new(TOKEN.as_bytes().to_vec()),
                }
            ),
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
            again
                .out
                .contains("recorded as done: the signer's list is not read again"),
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

    fn sets(rig: &Rig) -> usize {
        commands(rig)
            .iter()
            .filter(|c| c.contains("recipients --keys /keys set"))
            .count()
    }

    #[test]
    fn gd45_a_different_list_is_shown_and_left_alone_unless_the_flag_is_given() {
        let rig = rig();
        let other = pq_recipient();
        rig.host.with(|w| w.signer_recipients = vec![other.clone()]);
        let ran = rig.run();
        let err = ran.result.unwrap_err();
        assert_eq!(err.exit_code(), 2, "{}", err.message());
        assert!(
            err.message().contains("--replace-signer-recipients"),
            "{}",
            err.message()
        );
        // Both lists are on the screen: what is there, and what would replace it.
        assert!(ran.out.contains("It holds:"), "{}", ran.out);
        assert!(ran.out.contains(&other), "{}", ran.out);
        assert!(
            ran.out.contains("would replace that list with:"),
            "{}",
            ran.out
        );
        assert!(ran.out.contains(&rig.recipient), "{}", ran.out);
        assert_eq!(sets(&rig), 0, "nothing was set");
        assert_eq!(rig.host.0.borrow().signer_recipients, vec![other]);
        assert_eq!(
            rig.store().load().unwrap().stage("signer_recipients"),
            Some(stratum_deploy::state::Status::Failed),
            "the stage did not complete"
        );
    }

    #[test]
    fn gd45_the_flag_replaces_a_different_list_and_both_lists_were_shown_first() {
        let mut rig = rig();
        rig.copts.replace_signer_recipients = true;
        let other = pq_recipient();
        rig.host.with(|w| w.signer_recipients = vec![other.clone()]);
        let ran = ran_ok(&rig);
        assert!(ran.out.contains(&other), "{}", ran.out);
        assert!(
            ran.out.contains("--replace-signer-recipients was given"),
            "{}",
            ran.out
        );
        assert_eq!(sets(&rig), 1);
        assert_eq!(
            rig.host.0.borrow().signer_recipients,
            vec![rig.recipient.clone()]
        );
    }

    #[test]
    fn gd45_once_the_stage_is_done_a_later_rotation_of_the_signers_list_is_left_alone() {
        let rig = rig();
        ran_ok(&rig);
        assert_eq!(sets(&rig), 1);
        // The operator rotates the signer's list on purpose.
        let rotated = pq_recipient();
        rig.host
            .with(|w| w.signer_recipients = vec![rotated.clone()]);
        let again = rig.run();
        assert!(again.result.is_ok(), "{:?}\n{}", again.result, again.out);
        assert!(
            again
                .out
                .contains("a list changed since is yours to manage"),
            "{}",
            again.out
        );
        assert_eq!(sets(&rig), 1, "nothing was set again");
        assert_eq!(rig.host.0.borrow().signer_recipients, vec![rotated]);
        let shows = commands(&rig)
            .iter()
            .filter(|c| c.contains("recipients --keys /keys show"))
            .count();
        assert_eq!(shows, 1, "the list was not even read again");
    }

    #[test]
    fn gd45_a_refusal_leaves_the_stage_open_so_the_flag_can_still_finish_it() {
        let mut rig = rig();
        let other = pq_recipient();
        rig.host.with(|w| w.signer_recipients = vec![other]);
        assert!(rig.run().result.is_err());
        rig.copts.replace_signer_recipients = true;
        let ran = ran_ok(&rig);
        assert!(
            ran.out.contains("--replace-signer-recipients was given"),
            "{}",
            ran.out
        );
        assert_eq!(
            rig.host.0.borrow().signer_recipients,
            vec![rig.recipient.clone()]
        );
    }

    #[test]
    fn gd45_a_list_that_holds_the_recipient_and_another_is_not_a_match() {
        // "Set to" is equality: a list with an extra recipient is a different list.
        let rig = rig();
        let other = pq_recipient();
        rig.host
            .with(|w| w.signer_recipients = vec![rig.recipient.clone(), other.clone()]);
        let ran = rig.run();
        assert_eq!(ran.result.unwrap_err().exit_code(), 2);
        assert_eq!(sets(&rig), 0);
        assert!(ran.out.contains(&other), "{}", ran.out);
    }

    #[test]
    fn gd45_a_list_the_flow_cannot_read_is_never_set_over() {
        let mut rig = rig();
        rig.copts.replace_signer_recipients = true;
        rig.host
            .with(|w| w.signer_recipients = vec!["Pulling image signer ...".into()]);
        let ran = rig.run();
        assert_eq!(ran.result.unwrap_err().exit_code(), 1);
        assert_eq!(sets(&rig), 0);
    }

    #[test]
    fn gd45_the_plan_shows_the_set_command_and_what_stops_it() {
        let mut rig = rig();
        let ran = rig.dry();
        assert!(ran.result.is_ok(), "{:?}\n{}", ran.result, ran.out);
        assert!(
            ran.out.contains("recipients --keys /keys set "),
            "the plan names the command that replaces the list: {}",
            ran.out
        );
        assert!(
            ran.out.contains("--replace-signer-recipients"),
            "{}",
            ran.out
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

    // ------------------------------------------------------- settled.json

    fn settled(rig: &Rig) -> Option<stratum_node_config::exchange::SettledFile> {
        let bytes = std::fs::read(
            rig.exchange_dir()
                .join(stratum_node_config::exchange::SETTLED_FILE),
        )
        .ok()?;
        stratum_node_config::exchange::SettledFile::from_bytes(&bytes).ok()
    }

    #[test]
    fn gd46_settled_json_names_the_node_once_the_restart_is_over_and_the_port_checked() {
        let rig = rig();
        ran_ok(&rig);
        assert_eq!(rig.host.0.borrow().node_restarts, 1);
        assert_eq!(settled(&rig).expect("written").node_did, rig.node.did());
    }

    #[test]
    fn gd46_settled_json_is_written_with_no_origin_too() {
        let mut rig = rig();
        rig.copts.canonical_origin = None;
        ran_ok(&rig);
        assert_eq!(settled(&rig).expect("written").node_did, rig.node.did());
    }

    #[test]
    fn gd46_a_squatter_that_takes_the_port_during_the_restart_gets_no_settled_json() {
        let rig = rig();
        rig.host.with(|w| w.restart_listener = Some(vec![1001]));
        let ran = rig.run();
        let err = ran.result.unwrap_err();
        assert_eq!(err.exit_code(), 2, "{}", err.message());
        assert!(settled(&rig).is_none());
    }

    #[test]
    fn gd46_settled_json_names_the_account_and_the_hosts_clock_for_the_hosts_own_check() {
        let rig = rig();
        ran_ok(&rig);
        let file = settled(&rig).expect("written");
        assert_eq!(file.node_account.as_deref(), Some("stratum-node"));
        assert!(file.written_at.is_some());
    }

    #[test]
    fn f1_a_settled_json_from_an_earlier_run_is_removed_when_the_next_run_starts() {
        let rig = rig();
        ran_ok(&rig);
        assert!(settled(&rig).is_some());
        // The next run stops at its first stage: a squatter holds the port.
        rig.host.with(|w| w.listener_override = Some(vec![1001]));
        let ran = rig.run();
        assert!(ran.result.is_err());
        assert!(
            settled(&rig).is_none(),
            "an old settled.json outlived the start of a run that did not finish"
        );
    }

    fn check_with(
        rig: &Rig,
        account: &str,
        did: stratum_node_core::DidNostr,
    ) -> Result<String, stratum_deploy::error::DeployError> {
        stratum_deploy::check::check_node(&rig.host, &*rig.node, account, rig.node.port, did)
    }

    #[test]
    fn f1_check_node_passes_for_the_node_account_and_prints_one_strict_line() {
        let rig = rig();
        rig.host.with(|w| w.node_started = true);
        let line = stratum_deploy::check::check_node(
            &rig.host,
            &*rig.node,
            "stratum-node",
            rig.node.port,
            rig.node.did(),
        )
        .expect("passes");
        assert_eq!(
            stratum_node_config::exchange::parse_node_check_reply(line.as_bytes()),
            Some((rig.node.did(), 900))
        );
    }

    #[test]
    fn f1_check_node_refuses_a_squatter_another_did_root_and_a_bad_account_name() {
        let rig = rig();
        rig.host.with(|w| w.node_started = true);
        assert!(check_with(&rig, "stratum-node", rig.node.did()).is_ok());
        let check = |account: &str, did| check_with(&rig, account, did);
        assert!(check("stratum-node", other_key().public()).is_err());
        assert!(check("stratum node", rig.node.did()).is_err());
        assert!(check("no-such-account", rig.node.did()).is_err());
        rig.host
            .with(|w| w.listener_override = Some(vec![900, 1001]));
        assert!(check("stratum-node", rig.node.did()).is_err());
        rig.host.with(|w| w.listener_override = Some(vec![]));
        assert!(check("stratum-node", rig.node.did()).is_err());
    }

    #[test]
    fn f1_check_node_refuses_an_owner_that_changes_between_the_did_read_and_the_second_look() {
        let rig = rig();
        rig.host.with(|w| w.node_started = true);
        // The first look finds only the node account; another user's socket
        // appears while `/readyz` is answered, and the second look sees it.
        rig.node.squat_during_readyz.set(true);
        let err = check_with(&rig, "stratum-node", rig.node.did()).expect_err("a late squatter");
        assert_eq!(err.exit_code(), 2, "a refusal: {}", err.message());
        assert!(err.message().contains("1001"), "{}", err.message());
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
        let mutations = rig.host.mutations().len();
        let again = rig.run();
        assert!(again.result.is_ok());
        assert_eq!(
            again.out.matches("already done").count(),
            4,
            "{}",
            again.out
        );
        assert_eq!(
            rig.host.mutations().len(),
            mutations,
            "a second run changes nothing, and does not start the signer's one-off container"
        );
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
    fn gd43c_a_server_error_keeps_the_saved_request_and_the_next_run_resends_exactly_it() {
        let rig = rig();
        rig.node.server_error_once.set(true);
        let err = rig.run().result.unwrap_err();
        assert!(err.message().contains("HTTP 500"), "{}", err.message());
        let kept = std::fs::read(rig.state_dir().join(SAVED_REQUEST)).unwrap();
        // The next run resends those bytes, without the token. The node never
        // stored that claim (it failed before looking at it), so it refuses a
        // resend that has no token, and the flow says what that means.
        let again = rig.run();
        let err = again.result.unwrap_err();
        assert!(
            err.message().contains("never stored this claim"),
            "{}",
            err.message()
        );
        assert_eq!(
            *rig.node.claim_calls.borrow(),
            vec![
                ClaimCall { had_token: true },
                ClaimCall { had_token: false }
            ],
            "the resend carried no token"
        );
        assert!(
            again.out.contains("resending the saved claim request"),
            "{}",
            again.out
        );
        assert_ne!(kept.len(), 0);
        assert!(
            !rig.state_dir().join(SAVED_REQUEST).exists(),
            "a refusal is an answer: the saved request is removed"
        );
        // A third run asks for a fresh challenge and claims.
        let third = rig.run();
        assert!(third.result.is_ok(), "{:?}\n{}", third.result, third.out);
        assert_eq!(rig.node.administrator(), Some(rig.operator.did()));
    }

    #[test]
    fn gd43_a_half_written_value_is_removed_and_one_written_by_rename_is_used() {
        // Why the operator's side writes to a temporary name and renames: the
        // host takes a value it cannot parse out of the directory, so a value
        // written in place can be unlinked half written.
        let rig = rig();
        let operator = Rc::clone(&rig.operator);
        let step = std::cell::Cell::new(0_u32);
        let person = rig.person(move || {
            let Some(good) = operator.sign() else { return };
            match step.get() {
                0 => operator.write(&good[..good.len() / 2]),
                1 => operator.write_by_rename(&good),
                _ => {}
            }
            step.set(step.get() + 1);
        });
        let ran = rig.run_with(person);
        assert!(ran.result.is_ok(), "{:?}\n{}", ran.result, ran.out);
        assert!(ran.out.contains("refused, and not sent"), "{}", ran.out);
        assert_eq!(rig.node.administrator(), Some(rig.operator.did()));
        let names: Vec<_> = std::fs::read_dir(rig.exchange_dir())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            !names.iter().any(|n| n.contains("partial")),
            "no temporary file is left: {names:?}"
        );
    }

    // ------------------------------------------- the review of PR 143 (B1, B2, S1 to S5)

    /// Stage S6 is the stage that refused, not S8 behind it: S6 is recorded as
    /// failed and S8 never started.
    fn assert_s6_refused(rig: &Rig) {
        let rec = rig.record();
        assert_eq!(
            rec.stage("node_up"),
            Some(stratum_deploy::state::Status::Failed)
        );
        assert_eq!(rec.stage("claim"), None);
    }

    fn squatter_appears(rig: &Rig, owners: Vec<u32>) {
        rig.host.with(|w| w.listener_override = Some(owners));
    }

    fn cp_ran(rig: &Rig) -> usize {
        commands(rig)
            .iter()
            .filter(|c| c.contains(" node cp "))
            .count()
    }

    #[test]
    fn gd41_a_port_that_the_node_account_does_not_alone_hold_gets_nothing_at_all() {
        // Another user, two owners (one of them the node), root's proxy, and no
        // listener at all.
        for owners in [vec![1001], vec![900, 1001], vec![0], vec![]] {
            let rig = rig();
            squatter_appears(&rig, owners.clone());
            let ran = rig.run();
            let err = ran.result.unwrap_err();
            let exit = if owners.is_empty() { 1 } else { 2 };
            assert_eq!(err.exit_code(), exit, "{owners:?}: {}", err.message());
            assert_eq!(rig.node.challenge_requests.get(), 0, "{owners:?}");
            assert!(rig.node.claim_calls.borrow().is_empty(), "{owners:?}");
            assert_eq!(cp_ran(&rig), 0, "the token was not read: {owners:?}");
            assert!(
                rig.record().input("node_did").is_none(),
                "an identity is pinned only from the node's own socket: {owners:?}"
            );
            assert!(!rig.exchange_dir().exists(), "{owners:?}");
        }
    }

    #[test]
    fn gd41_a_squatter_who_appears_after_the_challenge_is_found_before_the_token_is_read() {
        let rig = rig();
        let _ = until_challenge(&rig);
        squatter_appears(&rig, vec![1001]);
        let ran = rig.run();
        let err = ran.result.unwrap_err();
        assert_eq!(err.exit_code(), 2, "{}", err.message());
        assert!(
            err.message().contains("user ID [1001]"),
            "{}",
            err.message()
        );
        assert_eq!(cp_ran(&rig), 0, "the token was not read");
        assert!(rig.node.claim_calls.borrow().is_empty());
        assert!(rig.store().read_aux(SAVED_REQUEST).unwrap().is_none());
    }

    #[test]
    fn gd41_a_squatter_who_appears_while_the_token_is_being_read_gets_no_token() {
        let rig = rig();
        let host = rig.host.clone();
        rig.host.with(|w| {
            w.secret_hook =
                stratum_deploy::testing::Hook(Some(Rc::new(std::cell::RefCell::new(move || {
                    host.with(|w| w.listener_override = Some(vec![1001]));
                }))));
        });
        let ran = rig.run();
        let err = ran.result.unwrap_err();
        assert_eq!(err.exit_code(), 2, "{}", err.message());
        assert_eq!(cp_ran(&rig), 1, "the token was read once");
        assert!(
            rig.node.claim_calls.borrow().is_empty(),
            "and sent to no one"
        );
        assert!(rig.store().read_aux(SAVED_REQUEST).unwrap().is_none());
        assert_no_token(&rig, &ran.out, "squatter at the send");
    }

    #[test]
    fn gd41_the_resend_after_a_lost_answer_also_checks_who_answers() {
        let rig = rig();
        rig.node.drop_answer_after_commit.set(true);
        assert!(rig.run().result.is_err());
        squatter_appears(&rig, vec![1001]);
        let again = rig.run();
        assert_eq!(again.result.unwrap_err().exit_code(), 2);
        assert_eq!(rig.node.claim_calls.borrow().len(), 1, "nothing was resent");
        assert!(rig.state_dir().join(SAVED_REQUEST).exists());
    }

    #[test]
    fn gd41_an_account_that_is_root_or_unknown_cannot_vouch_for_the_port() {
        let rig = rig();
        rig.host
            .with(|w| w.accounts.get_mut("stratum-node").unwrap().uid = 0);
        let err = rig.run().result.unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(
            err.message().contains("not an unprivileged account"),
            "{}",
            err.message()
        );
        assert_eq!(rig.node.challenge_requests.get(), 0);
    }

    #[test]
    fn gd43b_the_retry_after_the_wait_checks_the_port_again_before_asking() {
        let rig = rig();
        rig.node.cap.set(1);
        rig.node.challenge(&other_key().public(), 0, &[]).unwrap();
        let host = rig.host.clone();
        rig.host.with(|w| {
            w.sleep_hook =
                stratum_deploy::testing::Hook(Some(Rc::new(std::cell::RefCell::new(move || {
                    host.with(|w| w.listener_override = Some(vec![1001]));
                }))));
        });
        let err = rig.run().result.unwrap_err();
        assert_eq!(err.exit_code(), 2, "{}", err.message());
        assert_eq!(
            rig.node.challenge_requests.get(),
            2,
            "the pre-fill and the refused attempt: the retry was not sent"
        );
    }

    #[test]
    fn gd43b_a_node_claimed_during_the_wait_is_reported_as_claimed_not_as_a_conflict() {
        let rig = rig();
        rig.node.cap.set(1);
        rig.node.challenge(&other_key().public(), 0, &[]).unwrap();
        let node = Rc::clone(&rig.node);
        let host = rig.host.clone();
        let start = rig.host.now_unix();
        let done = std::cell::Cell::new(false);
        rig.host.with(|w| {
            w.sleep_hook =
                stratum_deploy::testing::Hook(Some(Rc::new(std::cell::RefCell::new(move || {
                    if host.now_unix() >= start + 305 && !done.replace(true) {
                        node.claim_as_other(&other_key());
                    }
                }))));
        });
        let err = rig.run().result.unwrap_err();
        assert!(
            err.message()
                .contains("records no claim made by this deployment"),
            "{}",
            err.message()
        );
        assert!(!err.message().contains("HTTP 409"), "{}", err.message());
    }

    #[test]
    fn gd40a_a_recorded_identity_is_never_overwritten_by_a_node_that_comes_up_with_another() {
        let rig = rig();
        let mut rec = rig.record();
        rec.set_input("node_did", &other_key().public().to_string());
        rig.store().save(&rec).unwrap();
        // The node is down at the check, so the stage runs `node up -d`.
        let err = rig.run().result.unwrap_err();
        assert_eq!(err.exit_code(), 2, "{}", err.message());
        assert!(err.message().contains("another node"), "{}", err.message());
        assert_eq!(
            rig.record().input("node_did"),
            Some(other_key().public().to_string().as_str()),
            "the pin is what it was"
        );
        assert_eq!(rig.node.challenge_requests.get(), 0);
        assert_s6_refused(&rig);
    }

    #[test]
    fn gd40a_a_node_that_was_down_at_the_check_keeps_its_pin_and_the_claim_goes_on() {
        let rig = rig();
        let _ = until_challenge(&rig);
        let pinned = rig.record().input("node_did").unwrap().to_owned();
        assert_eq!(pinned, rig.node.did().to_string());
        // A reboot: the node is down when the flow looks again.
        rig.host.with(|w| w.node_started = false);
        let ran = rig.run();
        assert!(ran.result.is_ok(), "{:?}\n{}", ran.result, ran.out);
        assert_eq!(rig.record().input("node_did"), Some(pinned.as_str()));
        assert_eq!(rig.node.administrator(), Some(rig.operator.did()));
    }

    #[test]
    fn gd40a_after_the_operators_own_claim_a_down_node_is_never_called_claimed_by_someone_else() {
        let rig = rig();
        ran_ok(&rig);
        // A reboot after the claim: the node is down at the check, and comes up
        // claimed. Its pod server reads the origin at start.
        rig.host.with(|w| w.node_started = false);
        let ran = rig.run();
        assert!(ran.result.is_ok(), "{:?}\n{}", ran.result, ran.out);
        assert!(!ran.out.contains("someone else"), "{}", ran.out);
        assert!(!ran.out.contains("down --volumes"), "{}", ran.out);
        assert!(
            !commands(&rig).iter().any(|c| c.contains(" down")),
            "nothing destructive was run"
        );
        assert_eq!(
            rig.record().input("claimed_by"),
            Some(rig.operator.did().to_string().as_str())
        );
    }

    #[test]
    fn gd40a_a_claimed_node_with_our_pin_and_no_claim_of_ours_is_not_adopted_when_it_was_down() {
        let rig = rig();
        let _ = until_challenge(&rig);
        // The node is down; while it is, someone else claims it.
        rig.host.with(|w| w.node_started = false);
        rig.node.claim_as_other(&other_key());
        let err = rig.run().result.unwrap_err();
        assert_eq!(err.exit_code(), 2);
        assert!(
            err.message()
                .contains("records no claim made by this deployment"),
            "{}",
            err.message()
        );
        assert!(
            err.message().contains("with your own key"),
            "the node's own administrator is not assumed: {}",
            err.message()
        );
        assert!(rig.record().input("claimed_by").is_none());
        assert!(rig.node.claim_calls.borrow().is_empty());
        assert_s6_refused(&rig);
    }

    #[test]
    fn gd40a_a_node_that_forgot_our_claim_is_left_alone_with_no_advice_to_delete_anything() {
        let rig = rig();
        ran_ok(&rig);
        // Down at the check, and back with an empty state under the same identity.
        rig.host.with(|w| w.node_started = false);
        let fresh = stratum_store::Store::open(rig.tmp.path().join("fresh.db")).unwrap();
        *rig.node.store.borrow_mut() = fresh;
        let err = rig.run().result.unwrap_err();
        assert_eq!(err.exit_code(), 1, "{}", err.message());
        assert!(
            err.message().contains("recorded the claim of this node"),
            "{}",
            err.message()
        );
        assert!(!err.message().contains("volumes"), "{}", err.message());
        assert!(rig.record().input("claimed_by").is_some());
    }

    #[test]
    fn gd43_at_a_terminal_the_flow_looks_for_the_file_without_a_key_being_pressed() {
        /// A terminal where nobody types: the wait for the file must be a timed
        /// read, and the operator's machine writes the file meanwhile.
        struct Patient {
            inner: common::claim_rig::Person,
            operator: Rc<common::claim_rig::Operator>,
            waited: Rc<std::cell::Cell<u64>>,
        }
        impl stratum_deploy::ui::Prompter for Patient {
            fn is_terminal(&self) -> bool {
                true
            }
            fn read_line(&mut self, question: &str) -> std::io::Result<Option<String>> {
                if question.contains("press Enter") {
                    return Err(std::io::Error::other(
                        "the wait for the signature blocked on a read",
                    ));
                }
                self.inner.read_line(question)
            }
            fn read_line_within(
                &mut self,
                question: &str,
                secs: u64,
            ) -> std::io::Result<stratum_deploy::ui::Read> {
                if question.contains("press Enter") {
                    self.waited.set(self.waited.get().max(secs));
                    self.operator.act();
                    return Ok(stratum_deploy::ui::Read::TimedOut);
                }
                self.inner.read_line_within(question, secs)
            }
        }
        let rig = rig();
        let waited = Rc::new(std::cell::Cell::new(0));
        let patient = Patient {
            inner: rig.person(|| ()),
            operator: Rc::clone(&rig.operator),
            waited: Rc::clone(&waited),
        };
        let ran = rig.run_with(patient);
        assert!(ran.result.is_ok(), "{:?}\n{}", ran.result, ran.out);
        assert!(
            (1..=10).contains(&waited.get()),
            "the file is looked at every few seconds, not once a keypress: {}",
            waited.get()
        );
    }

    // The bootstrap token's archive: only the one shape is accepted.

    fn token_entry(
        name: &str,
        kind: tar::EntryType,
        size: u64,
        data: &[u8],
        link: Option<&str>,
    ) -> Vec<u8> {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(kind);
        header.set_size(size);
        header.set_mode(0o600);
        if let Some(link) = link {
            header.set_link_name(link).unwrap();
        }
        let mut builder = tar::Builder::new(Vec::new());
        if name.len() < 100 {
            // The name goes into the header as it is, so names that `tar`'s own
            // `set_path` refuses (`..`, an absolute path) can be written too.
            header.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
            header.set_cksum();
            builder.append(&header, data).unwrap();
        } else {
            builder.append_data(&mut header, name, data).unwrap();
        }
        builder.into_inner().unwrap()
    }

    fn valid_token_line() -> Vec<u8> {
        format!("{TOKEN}\n").into_bytes()
    }

    fn archive_of(entries: &[Vec<u8>]) -> Vec<u8> {
        // Each entry above is a complete archive with its end blocks: drop the
        // 1024-byte end marker of all but the last.
        let mut all = Vec::new();
        for (i, entry) in entries.iter().enumerate() {
            let keep = if i + 1 == entries.len() {
                entry.len()
            } else {
                entry.len() - 1024
            };
            all.extend_from_slice(&entry[..keep]);
        }
        all
    }

    #[test]
    fn gd41_the_archive_of_the_token_is_accepted_in_one_shape_only() {
        let line = valid_token_line();
        let size = u64::try_from(line.len()).unwrap();
        let regular = |name: &str| token_entry(name, tar::EntryType::Regular, size, &line, None);
        // The control: exactly the shape `docker cp` makes.
        let control = rig();
        control
            .host
            .with(|w| w.token_archive = Some(regular("bootstrap-token")));
        assert!(control.run().result.is_ok(), "the control case is accepted");
        // `./bootstrap-token` is how some `tar` writers name the same file.
        let dotted = rig();
        dotted
            .host
            .with(|w| w.token_archive = Some(regular("./bootstrap-token")));
        let ran = dotted.run();
        assert!(ran.result.is_ok(), "{:?}\n{}", ran.result, ran.out);

        let cases: Vec<(&str, Vec<u8>)> = vec![
            (
                "a hard link of the right size",
                token_entry(
                    "bootstrap-token",
                    tar::EntryType::Link,
                    size,
                    &line,
                    Some("/etc/passwd"),
                ),
            ),
            (
                "a symbolic link of the right size",
                token_entry(
                    "bootstrap-token",
                    tar::EntryType::Symlink,
                    size,
                    &line,
                    Some("/etc/shadow"),
                ),
            ),
            (
                "a directory of the right size",
                token_entry(
                    "bootstrap-token",
                    tar::EntryType::Directory,
                    size,
                    &line,
                    None,
                ),
            ),
            ("another name", regular("other-file")),
            ("two leading ./", regular("././bootstrap-token")),
            ("a .. in the name", regular("../bootstrap-token")),
            ("an absolute name", regular("/bootstrap-token")),
            ("a trailing slash", regular("bootstrap-token/")),
            ("a directory in the name", regular("x/bootstrap-token")),
            (
                "a long name that ends in the right one",
                regular(&format!("{}/bootstrap-token", "d".repeat(150))),
            ),
            (
                "a second entry",
                archive_of(&[regular("bootstrap-token"), regular("second")]),
            ),
            (
                "a much larger file",
                token_entry(
                    "bootstrap-token",
                    tar::EntryType::Regular,
                    4096,
                    &vec![b'a'; 4096],
                    None,
                ),
            ),
            ("an empty archive", vec![0; 1024]),
        ];
        for (what, archive) in cases {
            let rig = rig();
            rig.host.with(|w| w.token_archive = Some(archive));
            let ran = rig.run();
            let err = ran.result.unwrap_err();
            assert!(
                err.message()
                    .contains("not a single small file named bootstrap-token"),
                "{what}: {}",
                err.message()
            );
            assert!(!err.message().contains(TOKEN), "{what}");
            assert!(
                rig.node.claim_calls.borrow().is_empty(),
                "{what}: nothing was sent"
            );
        }
    }
}
