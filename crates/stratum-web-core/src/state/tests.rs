//! Journeys through the reducer: each test drives messages in and checks
//! the state and the effects that come out.

use stratum_node_core::{profile_acl, ADMISSION_NOTICE_V1};

use super::*;
use crate::api::{Auth, Body, Method, ReadAs};
use crate::listing::EntryKind;

const ORIGIN: &str = "https://stratum.example";
const KEY: &str = "79be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
const NODE: &str = "c6047f9441ed7d6d3045406e95c07cd85c778e4b8cef3ca7abac09b95c709ee5";
const INVITATION: &str = "00112233445566778899aabbccddeeff";

const ENV: Env = Env {
    now: 1_700_000_000,
    random: [0xab; 16],
};

fn me() -> DidNostr {
    DidNostr::from_hex(KEY).expect("a valid key")
}

fn root() -> PodPath {
    PodPath::pod_root(&me())
}

fn file(name: &str) -> PodPath {
    root().join(name).expect("a valid name")
}

fn send(model: &mut Model, msg: Msg) -> Vec<Effect> {
    update(model, msg, &ENV)
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "every caller passes the value where a request's outcome goes"
)]
fn reply(status: u16, body: impl Into<Vec<u8>>) -> Result<Reply, Failure> {
    Ok(Reply {
        status,
        body: body.into(),
        ..Reply::default()
    })
}

fn refusal(status: u16, code: &str) -> Result<Reply, Failure> {
    reply(
        status,
        format!(r#"{{"error":{{"code":"{code}","message":"m"}}}}"#),
    )
}

fn operation(state: &str) -> Vec<u8> {
    let pod_url = if state == "reserved" {
        String::new()
    } else {
        format!("{ORIGIN}/pods/{KEY}/")
    };
    serde_json::json!({
        "operation_id": "op-1",
        "did": format!("did:nostr:{KEY}"),
        "state": state,
        "pod_url": pod_url,
    })
    .to_string()
    .into_bytes()
}

fn notice() -> Vec<u8> {
    serde_json::json!({
        "node": format!("did:nostr:{NODE}"),
        "origin": ORIGIN,
        "notice": ADMISSION_NOTICE_V1,
        "notice_sha256": admission_notice_v1_sha256().to_hex(),
    })
    .to_string()
    .into_bytes()
}

/// The requests among `effects`, with their tags.
fn requests(effects: &[Effect]) -> Vec<(&Tag, &Request)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Send(tag, request) => Some((tag, request)),
            _ => None,
        })
        .collect()
}

fn only_request(effects: &[Effect]) -> (&Tag, &Request) {
    let found = requests(effects);
    assert_eq!(found.len(), 1, "exactly one request in {effects:?}");
    found[0]
}

fn body_json(request: &Request) -> serde_json::Value {
    let Body::Bytes(bytes) = &request.body else {
        panic!("{} has no bytes", request.path)
    };
    serde_json::from_slice(bytes).expect("a JSON body")
}

fn banner(model: &Model) -> &str {
    model.banner.as_ref().map_or("", |b| b.text.as_str())
}

/// A page whose extension gave the key and whose node has not answered.
fn checking(fragment: &str) -> Model {
    let mut model = Model::new(ORIGIN, "stratum.example", fragment);
    let _ = model.start();
    send(&mut model, Msg::ExtensionFound);
    assert_eq!(send(&mut model, Msg::Connect), [Effect::AskPublicKey]);
    let effects = send(&mut model, Msg::PublicKey(Ok(KEY.to_owned())));
    let (tag, request) = only_request(&effects);
    assert_eq!(*tag, Tag::Membership);
    assert_eq!(request.path, "/api/v1/admission/operation");
    assert_eq!(request.auth, Auth::Signed);
    model
}

/// A page used by an active member, with the first screen's effects.
fn member(fragment: &str) -> (Model, Vec<Effect>) {
    let mut model = checking(fragment);
    let effects = send(
        &mut model,
        Msg::Response(Tag::Membership, reply(200, operation("active"))),
    );
    assert_eq!(model.session, Session::Member(me()));
    (model, effects)
}

// --- the doorway -----------------------------------------------------------

#[test]
fn the_page_waits_for_the_extension_and_says_when_there_is_none() {
    let mut model = Model::new(ORIGIN, "stratum.example", "");
    assert_eq!(model.start()[0], Effect::WaitForExtension);
    assert_eq!(model.session, Session::Looking);
    assert_eq!(send(&mut model, Msg::ExtensionMissing), []);
    assert_eq!(model.session, Session::NoExtension);
    assert_eq!(
        send(&mut model, Msg::Connect),
        [],
        "nothing to ask without an extension"
    );
    assert_eq!(
        send(&mut model, Msg::CheckExtension),
        [Effect::WaitForExtension]
    );
    send(&mut model, Msg::ExtensionFound);
    assert_eq!(model.session, Session::SignedOut);
}

#[test]
fn nothing_is_asked_of_the_extension_before_the_member_continues() {
    let mut model = Model::new(ORIGIN, "stratum.example", "#/profile");
    let effects = model.start();
    assert_eq!(requests(&effects), [], "no request before a key");
    assert_eq!(send(&mut model, Msg::ExtensionFound), []);
}

#[test]
fn a_locked_or_declining_extension_is_a_state_not_a_loop() {
    for (refusal, word) in [
        (KeyRefusal::Locked, "locked"),
        (KeyRefusal::Declined, "declined"),
    ] {
        let mut model = Model::new(ORIGIN, "stratum.example", "");
        send(&mut model, Msg::ExtensionFound);
        send(&mut model, Msg::Connect);
        let effects = send(&mut model, Msg::PublicKey(Err((refusal, "no".to_owned()))));
        assert_eq!(effects, [], "a refusal is not retried");
        assert_eq!(model.session, Session::KeyRefused(refusal));
        assert!(banner(&model).contains(word), "{}", banner(&model));
        // The member may ask again.
        assert_eq!(send(&mut model, Msg::Connect), [Effect::AskPublicKey]);
    }
}

#[test]
fn the_node_decides_who_is_a_member() {
    for (answer, session) in [
        (reply(200, operation("active")), Session::Member(me())),
        (refusal(403, "forbidden"), Session::NotMember(me())),
        (refusal(404, "not_found"), Session::NotMember(me())),
        (refusal(403, "suspended"), Session::Suspended(me())),
        (reply(200, operation("suspended")), Session::Suspended(me())),
        (reply(200, operation("removed")), Session::NotMember(me())),
    ] {
        let mut model = checking("");
        send(&mut model, Msg::Response(Tag::Membership, answer));
        assert_eq!(model.session, session);
    }
}

#[test]
fn an_unreachable_node_is_not_mistaken_for_no_membership() {
    let mut model = checking("");
    send(
        &mut model,
        Msg::Response(Tag::Membership, Err(Failure::Network)),
    );
    assert!(
        matches!(&model.session, Session::Unknown(key, text) if *key == me() && text.contains("reached")),
        "{:?}",
        model.session
    );
    // A stale clock is reported as such, not as "not a member".
    let mut model = checking("");
    let stale = Ok(Reply {
        status: 401,
        clock_ahead_secs: Some(300),
        ..Reply::default()
    });
    send(&mut model, Msg::Response(Tag::Membership, stale));
    assert!(
        matches!(&model.session, Session::Unknown(_, text) if text.contains("clock is about 5 minutes ahead")),
        "{:?}",
        model.session
    );
}

#[test]
fn a_membership_answer_about_another_key_is_not_believed() {
    let mut model = checking("");
    let other = String::from_utf8(operation("active"))
        .expect("utf-8")
        .replace(KEY, NODE);
    send(
        &mut model,
        Msg::Response(Tag::Membership, reply(200, other)),
    );
    assert!(
        matches!(model.session, Session::Unknown(..)),
        "{:?}",
        model.session
    );
}

// --- the pod ---------------------------------------------------------------

#[test]
fn a_member_lands_on_the_pod_and_its_listing_is_asked_for() {
    let (model, effects) = member("");
    let (tag, request) = only_request(&effects);
    assert_eq!(*tag, Tag::Listing(String::new()));
    assert_eq!(request.path, format!("/pods/{KEY}/"));
    assert_eq!(request.accept, "application/ld+json");
    assert_eq!(model.pod.listing, Load::Loading);
}

fn listing_body(names: &[&str]) -> Vec<u8> {
    let contains: Vec<serde_json::Value> = names
        .iter()
        .map(|name| serde_json::json!({"@id": format!("/pods/{KEY}/{name}")}))
        .collect();
    serde_json::json!({"ldp:contains": contains})
        .to_string()
        .into_bytes()
}

#[test]
fn a_listing_for_another_folder_is_ignored() {
    let (mut model, _) = member("#/pod/docs/");
    send(
        &mut model,
        Msg::Response(
            Tag::Listing(String::new()),
            reply(200, listing_body(&["a.txt"])),
        ),
    );
    assert_eq!(
        model.pod.listing,
        Load::Loading,
        "the stale answer is dropped"
    );
    let body = serde_json::json!({"ldp:contains": [{"@id": format!("/pods/{KEY}/docs/b.txt")}]});
    send(
        &mut model,
        Msg::Response(
            Tag::Listing("docs/".to_owned()),
            reply(200, body.to_string()),
        ),
    );
    let listing = model.pod.listing.ready().expect("ready");
    assert_eq!(listing.entries[0].name, "b.txt");
    assert_eq!(listing.entries[0].kind, EntryKind::File);
}

#[test]
fn a_new_folder_is_a_place_to_upload_into_not_a_request() {
    let (mut model, _) = member("");
    send(
        &mut model,
        Msg::Input(Field::FolderName, "my docs".to_owned()),
    );
    assert_eq!(send(&mut model, Msg::NewFolder), []);
    assert!(model.pod.folder_problem.is_some());
    send(&mut model, Msg::Input(Field::FolderName, "docs".to_owned()));
    assert_eq!(
        send(&mut model, Msg::NewFolder),
        [Effect::SetRoute(Route::Pod("docs/".to_owned()))],
        "no request creates it: the pod server makes a folder with its first file"
    );
    let effects = send(
        &mut model,
        Msg::RouteChanged(Route::Pod("docs/".to_owned())),
    );
    assert_eq!(only_request(&effects).1.path, format!("/pods/{KEY}/docs/"));
    send(
        &mut model,
        Msg::Response(Tag::Listing("docs/".to_owned()), refusal(404, "not_found")),
    );
    assert!(model.pod.missing);
    assert_eq!(model.pod.listing, Load::Ready(Listing::default()));
    assert_eq!(
        model.banner, None,
        "a folder that is not there yet is not an error"
    );
}

#[test]
fn an_upload_is_hashed_then_created_and_never_silently_overwrites() {
    let (mut model, _) = member("#/pod/docs/");
    send(&mut model, Msg::FileChosen("My Notes.txt".to_owned(), 5));
    let upload = model.pod.upload.clone().expect("chosen");
    assert_eq!(upload.name, "My-Notes.txt");
    assert_eq!(upload.problem, None);
    assert_eq!(send(&mut model, Msg::UploadStart), [Effect::HashChosenFile]);
    send(&mut model, Msg::HashProgress(5));
    let digest = Sha256Digest::of(b"hello");
    let effects = send(&mut model, Msg::FileHashed(Some(digest.to_hex())));
    let (tag, request) = only_request(&effects);
    let target = file("docs/My-Notes.txt");
    assert_eq!(*tag, Tag::Upload(target.clone()));
    assert_eq!(request.method, Method::Put);
    assert_eq!(request.path, target.as_str());
    assert_eq!(request.body, Body::ChosenFile);
    assert_eq!(
        request.payload,
        Some(digest),
        "the signed digest is the file's"
    );
    assert_eq!(request.content_type.as_deref(), Some("text/plain"));
    assert_eq!(request.precondition, Precondition::CreateOnly);

    // The name is taken: a second decision is needed.
    let effects = send(
        &mut model,
        Msg::Response(Tag::Upload(target.clone()), reply(412, "")),
    );
    assert_eq!(effects, []);
    assert_eq!(
        model.pod.upload.as_ref().map(|u| u.stage),
        Some(UploadStage::Exists)
    );
    let effects = send(&mut model, Msg::UploadReplace);
    assert_eq!(only_request(&effects).1.precondition, Precondition::None);

    // Done: the file is forgotten and the list fetched again.
    let effects = send(
        &mut model,
        Msg::Response(Tag::Upload(target), reply(201, "")),
    );
    assert!(effects.contains(&Effect::DropFile));
    assert_eq!(*only_request(&effects).0, Tag::Listing("docs/".to_owned()));
    assert_eq!(model.pod.upload, None);
    assert!(banner(&model).contains("Uploaded My-Notes.txt (5 B)"));
}

#[test]
fn a_file_that_is_too_large_or_badly_named_is_not_hashed_or_sent() {
    let (mut model, _) = member("");
    send(
        &mut model,
        Msg::FileChosen("big.bin".to_owned(), MAX_UPLOAD_BYTES + 1),
    );
    assert!(model
        .pod
        .upload
        .as_ref()
        .and_then(|u| u.problem.as_deref())
        .is_some_and(|p| p.contains("50 MiB")));
    assert_eq!(send(&mut model, Msg::UploadStart), []);

    send(
        &mut model,
        Msg::FileChosen("ok.txt".to_owned(), MAX_UPLOAD_BYTES),
    );
    assert_eq!(
        model.pod.upload.as_ref().and_then(|u| u.problem.clone()),
        None
    );
    send(
        &mut model,
        Msg::Input(Field::UploadName, "rules.acl".to_owned()),
    );
    assert!(model
        .pod
        .upload
        .as_ref()
        .is_some_and(|u| u.problem.is_some()));
    assert_eq!(send(&mut model, Msg::UploadStart), []);
    send(
        &mut model,
        Msg::Input(Field::UploadName, "ok.txt".to_owned()),
    );
    assert_eq!(send(&mut model, Msg::UploadStart), [Effect::HashChosenFile]);
    assert_eq!(send(&mut model, Msg::UploadCancel), [Effect::DropFile]);
    assert_eq!(model.pod.upload, None);
}

#[test]
fn a_lost_answer_to_a_write_is_reported_and_never_sent_again() {
    let (mut model, _) = member("");
    send(&mut model, Msg::FileChosen("a.txt".to_owned(), 1));
    send(&mut model, Msg::UploadStart);
    send(
        &mut model,
        Msg::FileHashed(Some(Sha256Digest::of(b"x").to_hex())),
    );
    let effects = send(
        &mut model,
        Msg::Response(Tag::Upload(file("a.txt")), Err(Failure::Network)),
    );
    assert_eq!(effects, [], "no automatic repeat");
    assert!(banner(&model).contains("may or may not"));
    assert_eq!(
        model.pod.upload.as_ref().map(|u| u.stage),
        Some(UploadStage::Chosen),
        "the member decides whether to send it again"
    );

    send(&mut model, Msg::AskDelete(file("a.txt")));
    send(&mut model, Msg::ConfirmDelete);
    let effects = send(
        &mut model,
        Msg::Response(Tag::Delete(file("a.txt")), Err(Failure::Network)),
    );
    assert_eq!(effects, []);
    assert!(banner(&model).contains("may or may not"));
}

#[test]
fn a_declined_signature_is_final() {
    let (mut model, _) = member("");
    send(&mut model, Msg::AskDelete(file("a.txt")));
    send(&mut model, Msg::ConfirmDelete);
    let effects = send(
        &mut model,
        Msg::Response(
            Tag::Delete(file("a.txt")),
            Err(Failure::Declined("User rejected".to_owned())),
        ),
    );
    assert_eq!(effects, []);
    assert!(banner(&model).contains("nothing was sent"));
    assert_eq!(model.pod.busy, None);
}

#[test]
fn deleting_needs_a_confirmation_and_spares_folders_and_access_rules() {
    let (mut model, _) = member("");
    send(&mut model, Msg::AskDelete(file("docs/")));
    assert_eq!(model.pod.deleting, None);
    send(&mut model, Msg::AskDelete(file("docs/.acl")));
    assert_eq!(model.pod.deleting, None);
    assert_eq!(
        send(&mut model, Msg::ConfirmDelete),
        [],
        "nothing was asked"
    );

    send(&mut model, Msg::AskDelete(file("a.txt")));
    assert_eq!(model.pod.deleting, Some(file("a.txt")));
    send(&mut model, Msg::CancelDelete);
    assert_eq!(send(&mut model, Msg::ConfirmDelete), []);

    send(&mut model, Msg::AskDelete(file("a.txt")));
    let effects = send(&mut model, Msg::ConfirmDelete);
    let (tag, request) = only_request(&effects);
    assert_eq!(*tag, Tag::Delete(file("a.txt")));
    assert_eq!(request.method, Method::Delete);
    let effects = send(
        &mut model,
        Msg::Response(Tag::Delete(file("a.txt")), reply(204, "")),
    );
    assert_eq!(*only_request(&effects).0, Tag::Listing(String::new()));
    assert!(banner(&model).contains("Deleted a.txt"));
}

#[test]
fn a_download_is_saved_and_never_shown() {
    let (mut model, _) = member("");
    let effects = send(&mut model, Msg::Download(file("page.html")));
    let (_, request) = only_request(&effects);
    assert_eq!(request.read, ReadAs::Blob(MAX_DOWNLOAD_BYTES));
    assert_eq!(
        send(&mut model, Msg::Download(file("other.txt"))),
        [],
        "one transfer at a time"
    );
    let html = Ok(Reply {
        status: 200,
        content_type: Some("text/html".to_owned()),
        blob_size: Some(10),
        ..Reply::default()
    });
    let effects = send(
        &mut model,
        Msg::Response(Tag::Download(file("page.html")), html),
    );
    assert_eq!(effects, [Effect::SaveBlob("page.html".to_owned())]);
    assert_eq!(model.pod.preview, None);
    assert_eq!(model.pod.busy, None);
}

fn preview_of(content_type: &str, size: u64) -> (Model, Vec<Effect>) {
    let (mut model, _) = member("");
    let path = file("thing");
    let effects = send(&mut model, Msg::OpenPreview(path.clone()));
    assert_eq!(effects[0], Effect::DropBlob, "an earlier image is released");
    let answer = Ok(Reply {
        status: 200,
        content_type: Some(content_type.to_owned()),
        blob_size: Some(size),
        ..Reply::default()
    });
    let effects = send(&mut model, Msg::Response(Tag::Preview(path), answer));
    (model, effects)
}

#[test]
fn only_inert_types_are_previewed() {
    for refused in [
        "text/html",
        "image/svg+xml",
        "application/pdf",
        "text/turtle",
    ] {
        let (model, effects) = preview_of(refused, 10);
        assert_eq!(effects, [Effect::DropBlob], "{refused}");
        assert_eq!(model.pod.preview, None, "{refused}");
        assert!(banner(&model).contains("Download it instead"), "{refused}");
    }
    let (model, effects) = preview_of("image/png", 10);
    assert_eq!(effects, [Effect::ShowImage("image/png")]);
    assert_eq!(
        model.pod.preview,
        Some(Preview::Image {
            name: "thing".to_owned()
        })
    );
    let (mut model, effects) = preview_of("application/json", 10);
    assert_eq!(effects, [Effect::ReadBlobText(MAX_PREVIEW_TEXT_BYTES)]);
    let effects = send(&mut model, Msg::PreviewText("{}".to_owned(), false));
    assert_eq!(effects, [Effect::DropBlob]);
    assert_eq!(
        model.pod.preview,
        Some(Preview::Text {
            name: "thing".to_owned(),
            text: "{}".to_owned(),
            truncated: false
        })
    );
    assert_eq!(send(&mut model, Msg::ClosePreview), [Effect::DropBlob]);
    assert_eq!(model.pod.preview, None);
}

#[test]
fn leaving_a_screen_releases_the_blob_and_the_chosen_file() {
    let (mut model, _) = member("");
    let effects = send(&mut model, Msg::RouteChanged(Route::Apps));
    assert!(effects.contains(&Effect::DropBlob));
    assert!(effects.contains(&Effect::DropFile));
}

#[test]
fn a_signature_from_another_key_signs_the_member_out() {
    let (mut model, _) = member("");
    let other = DidNostr::from_hex(NODE).expect("a valid key");
    let failure = Failure::BadEvent(SignedEventProblem::OtherKey {
        expected: me(),
        signed: other,
    });
    send(
        &mut model,
        Msg::Response(Tag::Listing(String::new()), Err(failure)),
    );
    assert_eq!(model.session, Session::SignedOut);
    assert!(banner(&model).contains("different key"));
}

#[test]
fn a_suspension_met_mid_session_closes_the_door() {
    let (mut model, _) = member("#/apps");
    send(
        &mut model,
        Msg::Response(Tag::Catalogue, refusal(403, "suspended")),
    );
    assert_eq!(model.session, Session::Suspended(me()));
}

// --- joining ---------------------------------------------------------------

/// A page on the join screen whose key holds no membership.
fn joiner() -> Model {
    let mut model = Model::new(ORIGIN, "stratum.example", &format!("#/join/{INVITATION}"));
    let effects = model.start();
    let (tag, request) = only_request(&effects);
    assert_eq!(*tag, Tag::Notice);
    assert_eq!(request.auth, Auth::Unsigned);
    assert_eq!(model.join.invitation, INVITATION);
    send(&mut model, Msg::ExtensionFound);
    send(&mut model, Msg::Response(Tag::Notice, reply(200, notice())));
    send(&mut model, Msg::Connect);
    send(&mut model, Msg::PublicKey(Ok(KEY.to_owned())));
    send(
        &mut model,
        Msg::Response(Tag::Membership, refusal(403, "forbidden")),
    );
    assert_eq!(model.session, Session::NotMember(me()));
    model
}

#[test]
fn joining_follows_the_client_step_for_step() {
    let mut model = joiner();

    // Redeem: the claim names the node from the notice and this key.
    let effects = send(&mut model, Msg::JoinStart);
    let (tag, request) = only_request(&effects);
    assert_eq!(*tag, Tag::Redeem);
    assert_eq!(request.path, "/api/v1/admission/redeem");
    let claim = body_json(request);
    assert_eq!(claim["purpose"], "stratum.admission.v1");
    assert_eq!(claim["node"], format!("did:nostr:{NODE}"));
    assert_eq!(claim["subject"], format!("did:nostr:{KEY}"));
    assert_eq!(claim["invitation"], INVITATION);
    assert_eq!(
        claim["notice_sha256"],
        admission_notice_v1_sha256().to_hex()
    );

    // Reserved: wait, then ask again.
    let effects = send(
        &mut model,
        Msg::Response(Tag::Redeem, reply(200, operation("reserved"))),
    );
    assert_eq!(effects, [Effect::After(1000, Box::new(Msg::JoinPoll))]);
    assert_eq!(model.join.stage, JoinStage::Waiting);
    assert_eq!(model.session, Session::Pending(me()));
    let effects = send(&mut model, Msg::JoinPoll);
    assert_eq!(*only_request(&effects).0, Tag::Operation);

    // Provisioned: read the card. The gate lags once, then has none.
    let effects = send(
        &mut model,
        Msg::Response(Tag::Operation, reply(200, operation("provisioned"))),
    );
    let card = Tag::Card(Purpose::Join, CardStep::ReadCard);
    assert_eq!(*only_request(&effects).0, card);
    let effects = send(
        &mut model,
        Msg::Response(card.clone(), refusal(403, "forbidden")),
    );
    assert_eq!(
        effects,
        [Effect::After(1500, Box::new(Msg::RetryCard(Purpose::Join)))]
    );
    let effects = send(&mut model, Msg::RetryCard(Purpose::Join));
    assert_eq!(*only_request(&effects).0, card);

    // Write the standard card, only if there is none.
    let effects = send(&mut model, Msg::Response(card, refusal(404, "not_found")));
    let (tag, request) = only_request(&effects);
    assert_eq!(*tag, Tag::Card(Purpose::Join, CardStep::WriteCard));
    assert_eq!(request.path, format!("/pods/{KEY}/profile/card"));
    assert_eq!(request.body, Body::Bytes(profile_card(&me()).into_bytes()));
    assert_eq!(request.content_type.as_deref(), Some("text/turtle"));
    assert_eq!(request.precondition, Precondition::CreateOnly);

    // Then the access rules beside it, the same way.
    let effects = send(
        &mut model,
        Msg::Response(
            Tag::Card(Purpose::Join, CardStep::WriteCard),
            reply(201, ""),
        ),
    );
    let (tag, request) = only_request(&effects);
    assert_eq!(*tag, Tag::Card(Purpose::Join, CardStep::ReadAcl));
    assert_eq!(request.path, format!("/pods/{KEY}/profile/card.acl"));
    let effects = send(
        &mut model,
        Msg::Response(
            Tag::Card(Purpose::Join, CardStep::ReadAcl),
            refusal(404, "not_found"),
        ),
    );
    let (tag, request) = only_request(&effects);
    assert_eq!(*tag, Tag::Card(Purpose::Join, CardStep::WriteAcl));
    assert_eq!(request.body, Body::Bytes(profile_acl(&me()).into_bytes()));
    assert_eq!(request.precondition, Precondition::CreateOnly);

    // Confirm, naming the node and the operation.
    let effects = send(
        &mut model,
        Msg::Response(Tag::Card(Purpose::Join, CardStep::WriteAcl), reply(201, "")),
    );
    let (tag, request) = only_request(&effects);
    assert_eq!(*tag, Tag::Confirm);
    assert_eq!(
        body_json(request),
        serde_json::json!({"node": format!("did:nostr:{NODE}"), "operation_id": "op-1"})
    );
    assert_eq!(model.join.stage, JoinStage::Confirming);

    // Active: a member, on their pod.
    let effects = send(
        &mut model,
        Msg::Response(Tag::Confirm, reply(200, operation("active"))),
    );
    assert_eq!(effects, [Effect::SetRoute(Route::Pod(String::new()))]);
    assert_eq!(model.session, Session::Member(me()));
    assert_eq!(model.join.stage, JoinStage::Done);

    // The good news survives the move to the pod; a problem would not.
    send(&mut model, Msg::RouteChanged(Route::Pod(String::new())));
    assert!(banner(&model).contains("You have joined"));
    model.banner = Some(Banner {
        kind: BannerKind::Error,
        text: "old problem".to_owned(),
    });
    send(&mut model, Msg::RouteChanged(Route::Profile));
    assert_eq!(model.banner, None);
}

#[test]
fn nothing_is_redeemed_without_a_good_invitation_and_a_checked_notice() {
    let mut model = joiner();
    send(
        &mut model,
        Msg::Input(Field::Invitation, "nonsense".to_owned()),
    );
    assert_eq!(send(&mut model, Msg::JoinStart), []);
    assert!(banner(&model).contains("32 characters"));

    // A notice that names another origin is refused, and so is the join.
    let mut model = Model::new(ORIGIN, "stratum.example", &format!("#/join/{INVITATION}"));
    let _ = model.start();
    send(&mut model, Msg::ExtensionFound);
    let elsewhere = String::from_utf8(notice())
        .expect("utf-8")
        .replace(ORIGIN, "https://elsewhere.example");
    send(
        &mut model,
        Msg::Response(Tag::Notice, reply(200, elsewhere)),
    );
    assert!(
        matches!(&model.join.notice, Load::Failed(text) if text.contains("nothing was signed"))
    );
    send(&mut model, Msg::Connect);
    send(&mut model, Msg::PublicKey(Ok(KEY.to_owned())));
    send(
        &mut model,
        Msg::Response(Tag::Membership, refusal(403, "forbidden")),
    );
    assert_eq!(send(&mut model, Msg::JoinStart), []);
}

#[test]
fn closed_invitations_and_a_refused_invitation_have_their_own_words() {
    for (status, code, words) in [
        (403, "invitations_disabled", "closed"),
        (403, "invitation_refused", "did not accept this invitation"),
        (409, "capacity_exhausted", "no free place"),
    ] {
        let mut model = joiner();
        send(&mut model, Msg::JoinStart);
        let effects = send(
            &mut model,
            Msg::Response(Tag::Redeem, refusal(status, code)),
        );
        assert_eq!(effects, []);
        assert_eq!(model.join.stage, JoinStage::Idle, "{code}");
        assert!(banner(&model).contains(words), "{code}: {}", banner(&model));
    }
}

#[test]
fn a_lost_redemption_is_looked_up_not_repeated() {
    let mut model = joiner();
    send(&mut model, Msg::JoinStart);
    let effects = send(
        &mut model,
        Msg::Response(Tag::Redeem, Err(Failure::Network)),
    );
    assert_eq!(effects, [], "the claim is not sent a second time");
    assert_eq!(model.join.stage, JoinStage::Lost);
    let effects = send(&mut model, Msg::JoinCheck);
    let (tag, request) = only_request(&effects);
    assert_eq!(*tag, Tag::Operation);
    assert_eq!(request.method, Method::Get);
    // The node knows no membership: the invitation was not used.
    send(
        &mut model,
        Msg::Response(Tag::Operation, refusal(403, "forbidden")),
    );
    assert_eq!(model.join.stage, JoinStage::Idle);
    assert_eq!(model.session, Session::NotMember(me()));
}

#[test]
fn provisioning_that_takes_long_is_handed_back_to_the_member() {
    let mut model = joiner();
    send(&mut model, Msg::JoinStart);
    let mut effects = send(
        &mut model,
        Msg::Response(Tag::Redeem, reply(200, operation("reserved"))),
    );
    let mut waits = Vec::new();
    while let [Effect::After(delay, _)] = effects.as_slice() {
        waits.push(*delay);
        send(&mut model, Msg::JoinPoll);
        effects = send(
            &mut model,
            Msg::Response(Tag::Operation, reply(200, operation("reserved"))),
        );
    }
    assert_eq!(waits, [1000, 2000, 4000, 8000, 15_000]);
    assert_eq!(effects, []);
    assert_eq!(model.join.stage, JoinStage::Stalled);
    assert_eq!(
        *only_request(&send(&mut model, Msg::JoinCheck)).0,
        Tag::Operation
    );
}

#[test]
fn a_membership_left_half_done_is_continued() {
    let mut model = checking("");
    let effects = send(
        &mut model,
        Msg::Response(Tag::Membership, reply(200, operation("provisioned"))),
    );
    assert_eq!(effects, [Effect::SetRoute(Route::Join(None))]);
    assert_eq!(model.session, Session::Pending(me()));
    let effects = send(&mut model, Msg::RouteChanged(Route::Join(None)));
    assert_eq!(*only_request(&effects).0, Tag::Notice);
    let effects = send(&mut model, Msg::Response(Tag::Notice, reply(200, notice())));
    assert_eq!(*only_request(&effects).0, Tag::Operation);
}

#[test]
fn a_card_that_is_not_the_members_does_not_stop_the_join() {
    let mut model = joiner();
    send(&mut model, Msg::JoinStart);
    send(
        &mut model,
        Msg::Response(Tag::Redeem, reply(200, operation("provisioned"))),
    );
    let foreign = Ok(Reply {
        status: 200,
        content_type: Some("text/html".to_owned()),
        body: b"<p>".to_vec(),
        ..Reply::default()
    });
    let effects = send(
        &mut model,
        Msg::Response(Tag::Card(Purpose::Join, CardStep::ReadCard), foreign),
    );
    assert_eq!(
        *only_request(&effects).0,
        Tag::Confirm,
        "as `stratum join` does: no rules are written beside a card it did not write"
    );
}

// --- the profile -----------------------------------------------------------

fn profile_page(card: Result<Reply, Failure>) -> (Model, Vec<Effect>) {
    let (mut model, effects) = member("#/profile");
    let read = Tag::Card(Purpose::Profile, CardStep::ReadCard);
    assert_eq!(*only_request(&effects).0, read);
    let effects = send(&mut model, Msg::Response(read, card));
    (model, effects)
}

#[test]
fn the_profile_screen_reads_and_writes_only_when_asked() {
    let (mut model, effects) = profile_page(refusal(404, "not_found"));
    assert_eq!(model.profile.card, Load::Ready(CardState::Missing));
    let acl = Tag::Card(Purpose::Profile, CardStep::ReadAcl);
    assert_eq!(
        *only_request(&effects).0,
        acl,
        "it reads on, and writes nothing"
    );
    let effects = send(
        &mut model,
        Msg::Response(acl.clone(), refusal(404, "not_found")),
    );
    assert_eq!(effects, []);
    assert_eq!(model.profile.acl, Load::Ready(AclState::Missing));

    let effects = send(&mut model, Msg::PublishProfile);
    let write = Tag::Card(Purpose::Profile, CardStep::WriteCard);
    assert_eq!(*only_request(&effects).0, write);
    assert_eq!(send(&mut model, Msg::PublishProfile), [], "not twice");
    let effects = send(&mut model, Msg::Response(write, reply(201, "")));
    assert_eq!(*only_request(&effects).0, acl);
    let effects = send(&mut model, Msg::Response(acl, refusal(404, "not_found")));
    let write_acl = Tag::Card(Purpose::Profile, CardStep::WriteAcl);
    assert_eq!(*only_request(&effects).0, write_acl);
    let effects = send(&mut model, Msg::Response(write_acl, reply(201, "")));
    assert_eq!(effects, []);
    assert_eq!(model.profile.card, Load::Ready(CardState::Standard));
    assert_eq!(model.profile.acl, Load::Ready(AclState::Standard));
    assert!(!model.profile.publishing);
    assert!(banner(&model).contains("published"));
}

#[test]
fn a_card_that_does_not_qualify_is_replaced_only_on_its_version() {
    let foreign = Ok(Reply {
        status: 200,
        content_type: Some("text/plain".to_owned()),
        etag: Some("\"v1\"".to_owned()),
        body: b"hello".to_vec(),
        ..Reply::default()
    });
    let (mut model, effects) = profile_page(foreign);
    assert_eq!(effects, [], "the rules beside an unknown card are not read");
    assert!(matches!(
        model.profile.card,
        Load::Ready(CardState::Conflict(_))
    ));
    assert_eq!(model.profile.card_text.as_deref(), Some("hello"));
    assert_eq!(send(&mut model, Msg::PublishProfile), []);
    assert_eq!(
        send(&mut model, Msg::ConfirmReplaceCard),
        [],
        "not without being asked first"
    );
    send(&mut model, Msg::AskReplaceCard);
    let effects = send(&mut model, Msg::ConfirmReplaceCard);
    let (tag, request) = only_request(&effects);
    assert_eq!(*tag, Tag::Card(Purpose::Profile, CardStep::ReplaceCard));
    assert_eq!(
        request.precondition,
        Precondition::IfMatch("\"v1\"".to_owned())
    );
    assert_eq!(request.body, Body::Bytes(profile_card(&me()).into_bytes()));

    // It changed meanwhile: nothing written, read again.
    let effects = send(
        &mut model,
        Msg::Response(
            Tag::Card(Purpose::Profile, CardStep::ReplaceCard),
            reply(412, ""),
        ),
    );
    assert_eq!(
        *only_request(&effects).0,
        Tag::Card(Purpose::Profile, CardStep::ReadCard)
    );
    assert!(banner(&model).contains("Nothing was written"));
}

#[test]
fn a_card_without_a_version_tag_is_not_replaced_blind() {
    let foreign = Ok(Reply {
        status: 200,
        content_type: Some("text/plain".to_owned()),
        body: b"hello".to_vec(),
        ..Reply::default()
    });
    let (mut model, _) = profile_page(foreign);
    send(&mut model, Msg::AskReplaceCard);
    assert_eq!(send(&mut model, Msg::ConfirmReplaceCard), []);
    assert!(banner(&model).contains("Nothing was written"));
}

// --- applications ----------------------------------------------------------

fn installation(byte: u8) -> InstallationId {
    InstallationId::from_bytes([byte; 16])
}

#[test]
fn the_apps_screen_asks_for_the_catalogue_and_the_installations() {
    let (model, effects) = member("#/apps");
    let tags: Vec<&Tag> = requests(&effects).into_iter().map(|(tag, _)| tag).collect();
    assert_eq!(tags, [&Tag::Catalogue, &Tag::Installations]);
    assert_eq!(model.apps.catalogue, Load::Loading);
}

#[test]
fn a_manual_run_needs_a_period_and_carries_a_fresh_operation_id() {
    let (mut model, _) = member("#/apps");
    let id = installation(1);
    send(&mut model, Msg::Input(Field::Period, "soon".to_owned()));
    assert_eq!(send(&mut model, Msg::Run(id)), []);
    assert!(banner(&model).contains("whole number"));
    send(&mut model, Msg::Input(Field::Period, " 12 ".to_owned()));
    let effects = send(&mut model, Msg::Run(id));
    let (tag, request) = only_request(&effects);
    assert_eq!(*tag, Tag::Run(id));
    assert_eq!(
        body_json(request),
        serde_json::json!({"operation_id": format!("web-{}", "ab".repeat(16)), "period": 12})
    );
    assert_eq!(send(&mut model, Msg::Run(id)), [], "one action at a time");
    let answer = format!(r#"{{"job":"{}","state":"pending"}}"#, "0a".repeat(16));
    let effects = send(&mut model, Msg::Response(Tag::Run(id), reply(200, answer)));
    assert_eq!(*only_request(&effects).0, Tag::Installation(id));
    assert!(banner(&model).contains("is pending"));
    assert!(!model.apps.busy);
}

#[test]
fn a_withdrawal_needs_a_confirmation_and_reports_what_is_left_to_clean() {
    let (mut model, _) = member("#/apps");
    let id = installation(2);
    assert_eq!(send(&mut model, Msg::ConfirmWithdraw), []);
    send(&mut model, Msg::AskWithdraw(id));
    send(&mut model, Msg::CancelWithdraw);
    assert_eq!(send(&mut model, Msg::ConfirmWithdraw), []);
    send(&mut model, Msg::AskWithdraw(id));
    let effects = send(&mut model, Msg::ConfirmWithdraw);
    let (tag, request) = only_request(&effects);
    assert_eq!(*tag, Tag::Withdraw(id));
    assert_eq!(
        request.path,
        format!("/api/v1/installations/{}/withdraw", "02".repeat(16))
    );
    let answer =
        br#"{"state":"withdrawn","authorisation":"enforcing","cleanup_pending":["reports/"]}"#;
    let effects = send(
        &mut model,
        Msg::Response(Tag::Withdraw(id), reply(200, answer.to_vec())),
    );
    let tags: Vec<&Tag> = requests(&effects).into_iter().map(|(tag, _)| tag).collect();
    assert_eq!(tags, [&Tag::Installation(id), &Tag::Jobs(id)]);
    let detail = model.apps.open.as_ref().expect("opened");
    assert_eq!(detail.cleanup_pending, ["reports/"]);
}

#[test]
fn an_action_whose_answer_is_lost_is_not_repeated() {
    let (mut model, _) = member("#/apps");
    let id = installation(3);
    let effects = send(&mut model, Msg::Resume(id));
    assert_eq!(*only_request(&effects).0, Tag::Resume(id));
    let effects = send(
        &mut model,
        Msg::Response(Tag::Resume(id), Err(Failure::Network)),
    );
    assert_eq!(effects, []);
    assert!(banner(&model).contains("may or may not"));
    assert!(!model.apps.busy);
}

#[test]
fn typing_does_not_redraw_the_page() {
    for field in [
        Field::Invitation,
        Field::FolderName,
        Field::UploadName,
        Field::Period,
    ] {
        assert!(Msg::Input(field, String::new()).is_quiet(), "{field:?}");
    }
    assert!(!Msg::Reload.is_quiet());
}

#[test]
fn the_attach_card_prints_the_command_for_this_origin() {
    assert_eq!(
        attach_command(ORIGIN),
        "stratum attach --origin https://stratum.example"
    );
}
