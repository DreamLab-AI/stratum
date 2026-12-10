//! The page's state, the messages that change it and the effects it asks for.

use stratum_node_core::{
    admission_notice_v1_sha256, profile_acl, profile_card, profile_card_path, AdmissionClaim,
    AdmissionFields, CatalogueEntry, DidNostr, InstallationId, InstallationView, JobView,
    MemberState, OperationId, PodPath, Sha256Digest, PROFILE_CONTENT_TYPE,
};

use crate::api::{Precondition, Request};
use crate::failure::{describe, Failure, Intent, Refusal};
use crate::files::{
    content_type_for, folder_target, preview_for, suggest_name, upload_target, PreviewKind,
    MAX_DOWNLOAD_BYTES, MAX_PREVIEW_IMAGE_BYTES, MAX_PREVIEW_TEXT_BYTES, MAX_UPLOAD_BYTES,
};
use crate::format;
use crate::join::{check_notice, check_operation, parse_invitation, parse_operation, Notice};
use crate::listing::Listing;
use crate::profile::{assess_acl, assess_card, public_card_url, AclState, CardState};
use crate::route::Route;
use crate::sign::SignedEventProblem;
use crate::tenant;

/// How many times the page asks for the membership by itself while a pod is
/// being provisioned. Each asking is a signature, so after these the member
/// asks again by hand.
const MAX_AUTO_POLLS: u32 = 5;

/// The waits before each automatic asking, in milliseconds.
const POLL_DELAYS_MS: [u32; 5] = [1000, 2000, 4000, 8000, 15_000];

/// How many times the first read of the card is repeated when the gate
/// still answers 403: it learns of a new member a moment after the
/// controller does.
const MAX_CARD_RETRIES: u32 = 4;

/// The wait before each such repeat, in milliseconds.
const CARD_RETRY_DELAY_MS: u32 = 1500;

/// The most of an existing card shown as text.
const MAX_CARD_TEXT_BYTES: usize = 16 * 1024;

/// What the member is told when the extension signs with another key than
/// the one the page is using.
const OTHER_KEY_TEXT: &str = "The extension is now using a different key, so nothing was sent. \
                              Continue with PodKey again to use that key.";

/// What the view layer supplies with every message: the time and fresh
/// random bytes. Nothing in this crate reads a clock or a generator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Env {
    /// The current time, in Unix seconds.
    pub now: u64,
    /// Sixteen bytes from the browser's generator, new for each message.
    pub random: [u8; 16],
}

/// Something fetched from the node: not asked for, on its way, here, or
/// failed with words for the member.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Load<T> {
    /// Not asked for.
    #[default]
    Idle,
    /// Asked for.
    Loading,
    /// Here.
    Ready(T),
    /// Failed; the text says why.
    Failed(String),
}

impl<T> Load<T> {
    /// Returns the value when it is here.
    pub fn ready(&self) -> Option<&T> {
        match self {
            Self::Ready(value) => Some(value),
            _ => None,
        }
    }
}

/// Why the extension gave no key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyRefusal {
    /// It is locked.
    Locked,
    /// The member, or the extension, said no.
    Declined,
}

/// Who is using the page, as far as it knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Session {
    /// Waiting, for up to three seconds, for `window.nostr` to appear.
    Looking,
    /// No extension appeared.
    NoExtension,
    /// An extension is there; it has not been asked for a key.
    SignedOut,
    /// It has been asked.
    AskingKey,
    /// It refused.
    KeyRefused(KeyRefusal),
    /// It gave this key; the node is being asked about it.
    Checking(DidNostr),
    /// The key holds no membership here.
    NotMember(DidNostr),
    /// The membership is suspended.
    Suspended(DidNostr),
    /// The membership exists and is not active yet; joining continues.
    Pending(DidNostr),
    /// An active member.
    Member(DidNostr),
    /// The node could not be asked; the text says why.
    Unknown(DidNostr, String),
}

impl Session {
    /// Returns the key the extension gave, whatever the node said of it.
    pub fn key(&self) -> Option<&DidNostr> {
        match self {
            Self::Checking(key)
            | Self::NotMember(key)
            | Self::Suspended(key)
            | Self::Pending(key)
            | Self::Member(key)
            | Self::Unknown(key, _) => Some(key),
            Self::Looking
            | Self::NoExtension
            | Self::SignedOut
            | Self::AskingKey
            | Self::KeyRefused(_) => None,
        }
    }

    /// Returns the key of an active member.
    pub fn member(&self) -> Option<&DidNostr> {
        match self {
            Self::Member(key) => Some(key),
            _ => None,
        }
    }
}

/// Whether a banner reports success or a problem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BannerKind {
    /// Something was done.
    Info,
    /// Something was not.
    Error,
}

/// One line above the screen saying what just happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Banner {
    /// Success or problem.
    pub kind: BannerKind,
    /// The words.
    pub text: String,
}

/// How far an upload has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadStage {
    /// A file is chosen and named.
    Chosen,
    /// Its SHA-256 is being computed; this many bytes are done.
    Hashing(u64),
    /// It is being signed and sent.
    Sending,
    /// The node holds a file of that name; replacing it needs a second
    /// decision.
    Exists,
}

/// The file about to be uploaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upload {
    /// Its name on the member's device.
    pub original: String,
    /// The name it will have in the pod; editable.
    pub name: String,
    /// Its length in bytes.
    pub size: u64,
    /// Why it cannot be sent as it stands, if it cannot.
    pub problem: Option<String>,
    /// How far it has got.
    pub stage: UploadStage,
    /// Its digest, once computed.
    pub sha256: Option<Sha256Digest>,
}

/// What is shown under the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Preview {
    /// Text, in a text node.
    Text {
        /// The file's name.
        name: String,
        /// Its text, cut at the preview limit.
        text: String,
        /// Whether it was cut.
        truncated: bool,
    },
    /// An image the view layer shows from a `blob:` URL it holds.
    Image {
        /// The file's name.
        name: String,
    },
}

/// The pod screen.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Pod {
    /// The current container's children.
    pub listing: Load<Listing>,
    /// The container does not exist yet: it will once a file is uploaded
    /// into it.
    pub missing: bool,
    /// The new-folder name being typed.
    pub folder_name: String,
    /// Why that name cannot be used, after an attempt.
    pub folder_problem: Option<String>,
    /// The file about to be uploaded.
    pub upload: Option<Upload>,
    /// The file whose deletion awaits confirmation.
    pub deleting: Option<PodPath>,
    /// The file being downloaded, previewed or deleted.
    pub busy: Option<PodPath>,
    /// The preview shown.
    pub preview: Option<Preview>,
}

/// The profile screen.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Profile {
    /// What the card is.
    pub card: Load<CardState>,
    /// The card's text, when it exists and is text.
    pub card_text: Option<String>,
    /// The card's entity tag, which a replacement is conditional on.
    pub etag: Option<String>,
    /// What the access rules beside it are.
    pub acl: Load<AclState>,
    /// A write the member asked for is in progress.
    pub publishing: bool,
    /// Replacing the card awaits confirmation.
    pub confirm_replace: bool,
    /// How often the first read was repeated while the gate caught up.
    pub retries: u32,
}

/// One installation opened for its jobs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallationDetail {
    /// Which.
    pub id: InstallationId,
    /// Its jobs.
    pub jobs: Load<Vec<JobView>>,
    /// Containers whose access rules still name the application after a
    /// withdrawal, as the node reported them.
    pub cleanup_pending: Vec<String>,
}

/// The applications screen.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Apps {
    /// The applications the node has approved.
    pub catalogue: Load<Vec<CatalogueEntry>>,
    /// The member's installations.
    pub installations: Load<Vec<InstallationView>>,
    /// The installation opened.
    pub open: Option<InstallationDetail>,
    /// The installation whose withdrawal awaits confirmation.
    pub confirm_withdraw: Option<InstallationId>,
    /// An action is being signed and sent.
    pub busy: bool,
    /// The period number being typed for a manual run.
    pub period: String,
}

/// How far joining has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JoinStage {
    /// Nothing sent yet.
    #[default]
    Idle,
    /// The invitation is being redeemed.
    Redeeming,
    /// The node is provisioning the pod; the page asks again by itself.
    Waiting,
    /// Still provisioning after the automatic askings; the member asks.
    Stalled,
    /// The answer to a write was lost; the member asks what happened.
    Lost,
    /// The profile card and its access rules are being written.
    Profile,
    /// The membership is being confirmed.
    Confirming,
    /// Joined.
    Done,
}

/// The join screen.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Join {
    /// The invitation as typed, pasted or carried in the fragment.
    pub invitation: String,
    /// The node's notice.
    pub notice: Load<Notice>,
    /// How far joining has got.
    pub stage: JoinStage,
    /// How many automatic askings have been made.
    pub polls: u32,
    /// The membership's operation, named when confirming.
    pub operation_id: Option<String>,
    /// The node's last provisioning error, if it reported one.
    pub last_error: Option<String>,
    /// The member asked for a membership left half done to be continued.
    /// Until then nothing is signed for it.
    pub resume_asked: bool,
}

/// The whole state of the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    /// The origin the page was served from: the node's canonical origin.
    pub origin: String,
    /// The origin's host, shown on the doorway.
    pub host: String,
    /// The screen.
    pub route: Route,
    /// Who is using it.
    pub session: Session,
    /// What just happened.
    pub banner: Option<Banner>,
    /// The pod screen.
    pub pod: Pod,
    /// The profile screen.
    pub profile: Profile,
    /// The applications screen.
    pub apps: Apps,
    /// The join screen.
    pub join: Join,
}

/// Which use of the profile-card steps an answer belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// The profile screen: reads by itself, writes only when asked.
    Profile,
    /// Joining: writes a missing card and missing rules, as `stratum join`
    /// does.
    Join,
}

/// One step of reading or writing the card and its access rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardStep {
    /// `GET` the card.
    ReadCard,
    /// `PUT` the standard card, only if there is none.
    WriteCard,
    /// `PUT` the standard card over the version read.
    ReplaceCard,
    /// `GET` the access rules.
    ReadAcl,
    /// `PUT` the standard access rules, only if there are none.
    WriteAcl,
}

/// What a request was for, so its answer finds its place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tag {
    /// The signer's membership, asked at the doorway.
    Membership,
    /// The node's notice.
    Notice,
    /// The redemption.
    Redeem,
    /// The signer's membership, asked while joining.
    Operation,
    /// The confirmation.
    Confirm,
    /// A profile-card step.
    Card(Purpose, CardStep),
    /// The listing of this container, relative to the pod root.
    Listing(String),
    /// A download.
    Download(PodPath),
    /// A preview.
    Preview(PodPath),
    /// An upload.
    Upload(PodPath),
    /// A deletion.
    Delete(PodPath),
    /// The catalogue.
    Catalogue,
    /// The installations.
    Installations,
    /// One installation.
    Installation(InstallationId),
    /// Its jobs.
    Jobs(InstallationId),
    /// A manual run.
    Run(InstallationId),
    /// A withdrawal.
    Withdraw(InstallationId),
    /// A resume after a restore.
    Resume(InstallationId),
}

/// An HTTP answer, whatever its status.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Reply {
    /// The status.
    pub status: u16,
    /// The `Content-Type` value.
    pub content_type: Option<String>,
    /// The `ETag` value.
    pub etag: Option<String>,
    /// The `Retry-After` value.
    pub retry_after: Option<String>,
    /// How far this device's clock is ahead of the answer's `Date`.
    pub clock_ahead_secs: Option<i64>,
    /// The body, when it was read into memory.
    pub body: Vec<u8>,
    /// The body's length, when it was kept as a `Blob` instead.
    pub blob_size: Option<u64>,
}

impl Reply {
    /// Returns `true` for a 2xx status.
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// Reads the answer as a refusal.
    pub fn refusal(&self) -> Refusal {
        Refusal::from_response(self.status, &self.body)
            .with_retry_after(self.retry_after.as_deref())
            .with_clock_ahead(self.clock_ahead_secs)
    }
}

/// A text field of the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    /// The invitation.
    Invitation,
    /// The new folder's name.
    FolderName,
    /// The uploaded file's name in the pod.
    UploadName,
    /// The period of a manual run.
    Period,
}

/// Something that happened: the member did something, or an effect ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Msg {
    /// `window.nostr` is there.
    ExtensionFound,
    /// It did not appear in time.
    ExtensionMissing,
    /// Look for it again.
    CheckExtension,
    /// Ask the extension for the key.
    Connect,
    /// The extension's answer: the key in hex, or why not, with its words.
    PublicKey(Result<String, (KeyRefusal, String)>),
    /// The fragment changed.
    RouteChanged(Route),
    /// Go to a screen.
    Navigate(Route),
    /// A request ended.
    Response(Tag, Result<Reply, Failure>),
    /// A text field changed.
    Input(Field, String),
    /// Close the banner.
    DismissBanner,
    /// Copy text to the clipboard.
    Copy(String),
    /// Fetch the current screen's data again.
    Reload,
    /// A file was chosen: its name and length.
    FileChosen(String, u64),
    /// Hash and send the chosen file.
    UploadStart,
    /// Send it over the file of the same name.
    UploadReplace,
    /// Forget the chosen file.
    UploadCancel,
    /// This many bytes of the file are hashed.
    HashProgress(u64),
    /// The file's digest in hex, or `None` when it could not be read.
    FileHashed(Option<String>),
    /// Go into a folder of the typed name.
    NewFolder,
    /// Download a file.
    Download(PodPath),
    /// Preview a file.
    OpenPreview(PodPath),
    /// The text of the previewed file, and whether it was cut.
    PreviewText(String, bool),
    /// Close the preview.
    ClosePreview,
    /// Ask whether to delete a file.
    AskDelete(PodPath),
    /// Delete it.
    ConfirmDelete,
    /// Keep it.
    CancelDelete,
    /// Write the standard card, or the standard access rules, where missing.
    PublishProfile,
    /// Ask whether to replace a card that does not qualify.
    AskReplaceCard,
    /// Replace it.
    ConfirmReplaceCard,
    /// Keep it.
    CancelReplaceCard,
    /// Accept the notice and redeem the invitation.
    JoinStart,
    /// Continue a membership that exists and is not active yet.
    JoinResume,
    /// Ask the node how the membership stands, by hand.
    JoinCheck,
    /// Ask the node how the membership stands, after a wait.
    JoinPoll,
    /// Read the card again, after a wait.
    RetryCard(Purpose),
    /// Open an installation.
    OpenInstallation(InstallationId),
    /// Close it.
    CloseInstallation,
    /// Run the typed period of an installation now.
    Run(InstallationId),
    /// Ask whether to withdraw an installation.
    AskWithdraw(InstallationId),
    /// Withdraw it.
    ConfirmWithdraw,
    /// Keep it.
    CancelWithdraw,
    /// Enable an installation's key again after a restore.
    Resume(InstallationId),
}

impl Msg {
    /// Returns `true` for typing into a field. The view is not drawn again
    /// for it, so the caret stays where it is; the view layer patches the
    /// one line that depends on the upload's name.
    pub fn is_quiet(&self) -> bool {
        matches!(self, Self::Input(..))
    }
}

/// Something for the view layer to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Wait up to three seconds for `window.nostr`, then say whether it is
    /// there.
    WaitForExtension,
    /// Ask the extension for the public key.
    AskPublicKey,
    /// Sign (if the request is signed) and send a request, then deliver its
    /// answer with this tag. Boxed: a request is several times the size of
    /// any other effect.
    Send(Tag, Box<Request>),
    /// Deliver a message after this many milliseconds.
    After(u32, Box<Msg>),
    /// Compute the chosen file's SHA-256 slice by slice.
    HashChosenFile,
    /// Offer the kept blob for saving under this name, then release it.
    SaveBlob(String),
    /// Show the kept blob as an image of this media type.
    ShowImage(&'static str),
    /// Read at most this many bytes of the kept blob as text.
    ReadBlobText(u64),
    /// Release the kept blob and any image shown from it.
    DropBlob,
    /// Forget the chosen file.
    DropFile,
    /// Set the fragment.
    SetRoute(Route),
    /// Replace the address of the current history entry with this screen's
    /// fragment, adding no entry and causing no navigation. Used to take an
    /// invitation out of the address once the state holds it.
    ReplaceRoute(Route),
    /// Write text to the clipboard.
    Copy(String),
}

impl Effect {
    /// Builds [`Effect::Send`].
    fn send(tag: Tag, request: Request) -> Self {
        Self::Send(tag, Box::new(request))
    }
}

impl Model {
    /// The address at which anyone may read the member's public card, or
    /// `None` while the member's card is not known to exist.
    ///
    /// The gate answers an address with no card behind it with its plain
    /// "no such route" error, so an address is offered only once the signed
    /// read of the card has found one that names its owner. A card that
    /// conflicts is not the member's to share either.
    #[must_use]
    pub fn public_card_address(&self) -> Option<String> {
        let owner = self.session.member()?;
        matches!(
            self.profile.card,
            Load::Ready(CardState::Standard | CardState::NamesOwner)
        )
        .then(|| public_card_url(&self.origin, owner))
    }

    /// Starts at `fragment` on a page served from `origin`, whose host is
    /// `host`.
    ///
    /// An invitation in the fragment is kept as the fragment says until
    /// [`Model::start`] moves it into the join screen's state.
    pub fn new(origin: &str, host: &str, fragment: &str) -> Self {
        Self {
            origin: origin.to_owned(),
            host: host.to_owned(),
            route: Route::parse(fragment),
            session: Session::Looking,
            banner: None,
            pod: Pod::default(),
            profile: Profile::default(),
            apps: Apps::default(),
            join: Join::default(),
        }
    }

    /// Returns the effects that start the page.
    ///
    /// When the page was opened at `#/join/<invitation>`, the invitation is
    /// moved into the state and the first effects include
    /// [`Effect::ReplaceRoute`], which takes it out of the address.
    pub fn start(&mut self) -> Vec<Effect> {
        let mut effects = vec![Effect::WaitForExtension];
        effects.extend(self.enter());
        self.planned(effects)
    }

    /// Marks each signed request among `effects` with the key the page is
    /// using now, which is the key its signature will be checked against.
    ///
    /// Every effect leaves the core through here, so no request can be
    /// planned without it. A signed request planned while there is no key
    /// carries none, and the view layer refuses it unsigned.
    fn planned(&self, effects: Vec<Effect>) -> Vec<Effect> {
        let key = self.session.key();
        effects
            .into_iter()
            .map(|effect| match effect {
                Effect::Send(tag, request) => Effect::send(tag, request.planned_for(key)),
                other => other,
            })
            .collect()
    }

    /// Returns the container the pod screen shows, for `owner`.
    pub fn container(&self, owner: &DidNostr) -> PodPath {
        let root = PodPath::pod_root(owner);
        match &self.route {
            Route::Pod(path) if !path.is_empty() => root.join(path).unwrap_or(root),
            _ => root,
        }
    }

    fn info(&mut self, text: impl Into<String>) {
        self.banner = Some(Banner {
            kind: BannerKind::Info,
            text: text.into(),
        });
    }

    fn error(&mut self, text: impl Into<String>) {
        self.banner = Some(Banner {
            kind: BannerKind::Error,
            text: text.into(),
        });
    }

    /// Reports a failed request, and changes who the page thinks is using
    /// it when the failure says so.
    fn fail(&mut self, failure: &Failure, intent: Intent) {
        self.error(describe(failure, intent));
        match failure {
            Failure::BadEvent(SignedEventProblem::OtherKey { expected, .. }) => {
                match self.session.key() {
                    // The key the page is using is not the extension's any
                    // more: the member is signed out.
                    Some(key) if key == expected => {
                        self.session = Session::SignedOut;
                        self.error(OTHER_KEY_TEXT);
                    }
                    // A request planned for a key the page has since
                    // replaced. It was not sent, and it says nothing about
                    // the key in use now.
                    Some(_) => self.error(
                        "A request made before the key was changed was not sent. Nothing was \
                         done with the earlier key.",
                    ),
                    // Already signed out, or asking for the new key: a
                    // request queued behind the one that found the change.
                    None => self.error(OTHER_KEY_TEXT),
                }
            }
            Failure::Refused(refusal) if refusal.is("suspended") => {
                if let Some(key) = self.session.key().copied() {
                    self.session = Session::Suspended(key);
                }
            }
            _ => {}
        }
    }

    /// Reports an answer whose status the page did not expect.
    fn refuse(&mut self, reply: &Reply, intent: Intent) {
        self.fail(&Failure::Refused(reply.refusal()), intent);
    }

    /// Fetches what the current screen shows.
    fn enter(&mut self) -> Vec<Effect> {
        let mut effects = vec![Effect::DropBlob, Effect::DropFile];
        self.pod = Pod::default();
        self.apps.open = None;
        self.apps.confirm_withdraw = None;
        if let Route::Join(token) = &mut self.route {
            if let Some(token) = token.take() {
                // The state holds the invitation from here on, and the
                // address stops holding it: neither the address bar nor the
                // history entry (so neither Back, a synced history nor a
                // screenshot) shows it. An invitation being redeemed is not
                // swapped for another.
                if self.join.stage == JoinStage::Idle {
                    self.join.invitation = token;
                }
                effects.push(Effect::ReplaceRoute(Route::Join(None)));
            }
            if matches!(self.join.notice, Load::Idle | Load::Failed(_)) {
                self.join.notice = Load::Loading;
                effects.push(Effect::send(Tag::Notice, Request::notice()));
            }
            effects.extend(self.resume_join());
            return effects;
        }
        let Some(owner) = self.session.member().copied() else {
            return effects;
        };
        match &self.route {
            Route::Pod(path) => {
                self.pod.listing = Load::Loading;
                let container = self.container(&owner);
                effects.push(Effect::send(
                    Tag::Listing(path.clone()),
                    Request::list(&container),
                ));
            }
            Route::Profile => {
                self.profile = Profile {
                    card: Load::Loading,
                    ..Profile::default()
                };
                effects.push(read_card(Purpose::Profile, &owner));
            }
            Route::Apps => {
                self.apps.catalogue = Load::Loading;
                self.apps.installations = Load::Loading;
                effects.push(Effect::send(Tag::Catalogue, Request::catalogue()));
                effects.push(Effect::send(Tag::Installations, Request::installations()));
            }
            Route::Join(_) => {}
        }
        effects
    }

    /// Continues a membership that exists but is not active, once the
    /// member has asked for that and the notice (which names the node) is
    /// here.
    ///
    /// Continuing signs and writes: it reads the membership, writes the
    /// profile card and its public-read access rules where missing, and
    /// confirms. So it starts from the member's own click
    /// ([`Msg::JoinResume`]) and never from the node's answer alone.
    fn resume_join(&mut self) -> Vec<Effect> {
        let ready = matches!(self.session, Session::Pending(_))
            && self.join.resume_asked
            && self.join.stage == JoinStage::Idle
            && self.join.notice.ready().is_some();
        if !ready {
            return Vec::new();
        }
        self.join.stage = JoinStage::Waiting;
        self.join.polls = 0;
        vec![Effect::send(Tag::Operation, Request::operation())]
    }
}

fn read_card(purpose: Purpose, owner: &DidNostr) -> Effect {
    Effect::send(
        Tag::Card(purpose, CardStep::ReadCard),
        Request::read(&profile_card_path(owner)),
    )
}

fn card_acl_path(owner: &DidNostr) -> PodPath {
    profile_card_path(owner)
        .acl_path()
        .expect("the profile card is not itself an ACL")
}

/// Returns the `stratum attach` command for the node at `origin`.
///
/// The page has no terminal. A workspace is opened from the member's own
/// machine with the command-line client, which this prints ready to copy.
///
/// # Examples
///
/// ```
/// use stratum_web_core::attach_command;
///
/// assert_eq!(
///     attach_command("https://stratum.example"),
///     "stratum attach --origin https://stratum.example",
/// );
/// ```
pub fn attach_command(origin: &str) -> String {
    format!("stratum attach --origin {origin}")
}

/// Makes an operation ID from sixteen random bytes: `web-` and 32 hex
/// digits, within the node's rule for operation IDs.
fn operation_id(random: &[u8; 16]) -> OperationId {
    format!("web-{}", hex::encode(random))
        .parse()
        .expect("`web-` and hex digits are a valid operation id")
}

/// Applies one message to the state and returns what the view layer must
/// now do.
///
/// This is the whole behaviour of the page: every decision about what to
/// fetch, sign, show or refuse is made here, from the message, the state
/// and `env`.
///
/// # Examples
///
/// ```
/// use stratum_web_core::{update, Effect, Env, Model, Msg, Session};
///
/// let mut model = Model::new("https://stratum.example", "stratum.example", "");
/// let env = Env { now: 1_700_000_000, random: [0; 16] };
/// assert_eq!(model.start()[0], Effect::WaitForExtension);
/// update(&mut model, Msg::ExtensionFound, &env);
/// assert_eq!(model.session, Session::SignedOut);
/// assert_eq!(update(&mut model, Msg::Connect, &env), [Effect::AskPublicKey]);
/// ```
pub fn update(model: &mut Model, msg: Msg, env: &Env) -> Vec<Effect> {
    let effects = apply(model, msg, env);
    model.planned(effects)
}

/// Decides what a message changes and asks for. [`update`] then marks the
/// requests with the key in use.
#[expect(
    clippy::too_many_lines,
    reason = "one arm per message; splitting the match would hide the table of behaviour"
)]
fn apply(model: &mut Model, msg: Msg, env: &Env) -> Vec<Effect> {
    match msg {
        Msg::ExtensionFound => {
            if matches!(model.session, Session::Looking | Session::NoExtension) {
                model.session = Session::SignedOut;
            }
            Vec::new()
        }
        Msg::ExtensionMissing => {
            if model.session == Session::Looking {
                model.session = Session::NoExtension;
            }
            Vec::new()
        }
        Msg::CheckExtension => {
            model.session = Session::Looking;
            vec![Effect::WaitForExtension]
        }
        Msg::Connect => match model.session {
            Session::Looking | Session::NoExtension | Session::AskingKey | Session::Checking(_) => {
                Vec::new()
            }
            _ => {
                model.session = Session::AskingKey;
                model.banner = None;
                vec![Effect::AskPublicKey]
            }
        },
        Msg::PublicKey(Ok(hex)) => {
            if let Ok(key) = DidNostr::from_hex(&hex) {
                // What was asked for under an earlier key is not asked for
                // under this one.
                model.join.resume_asked = false;
                model.session = Session::Checking(key);
                vec![Effect::send(Tag::Membership, Request::operation())]
            } else {
                model.session = Session::KeyRefused(KeyRefusal::Declined);
                model.error("The extension did not return a public key.");
                Vec::new()
            }
        }
        Msg::PublicKey(Err((refusal, text))) => {
            model.session = Session::KeyRefused(refusal);
            let failure = match refusal {
                KeyRefusal::Locked => Failure::Locked(text),
                KeyRefusal::Declined => Failure::Declined(text),
            };
            model.error(describe(&failure, Intent::Read));
            Vec::new()
        }
        Msg::RouteChanged(route) => {
            model.route = route;
            // A problem belongs to the screen it happened on. Good news that
            // came with the move ("You have joined") is kept.
            if model
                .banner
                .as_ref()
                .is_some_and(|banner| banner.kind == BannerKind::Error)
            {
                model.banner = None;
            }
            model.enter()
        }
        Msg::Navigate(route) => {
            if route == model.route {
                model.enter()
            } else {
                vec![Effect::SetRoute(route)]
            }
        }
        Msg::Reload => {
            model.banner = None;
            model.enter()
        }
        Msg::DismissBanner => {
            model.banner = None;
            Vec::new()
        }
        Msg::Copy(text) => {
            model.info("Copied.");
            vec![Effect::Copy(text)]
        }
        Msg::Input(field, value) => {
            match field {
                Field::Invitation => model.join.invitation = value,
                Field::FolderName => {
                    model.pod.folder_name = value;
                    model.pod.folder_problem = None;
                }
                Field::Period => model.apps.period = value,
                Field::UploadName => {
                    if let (Some(owner), true) =
                        (model.session.member().copied(), model.pod.upload.is_some())
                    {
                        let container = model.container(&owner);
                        if let Some(upload) = &mut model.pod.upload {
                            upload.name = value;
                            upload.stage = UploadStage::Chosen;
                            upload.problem = upload_problem(&container, upload);
                        }
                    }
                }
            }
            Vec::new()
        }
        Msg::Response(tag, result) => respond(model, tag, result, env),
        Msg::FileChosen(original, size) => {
            let Some(owner) = model.session.member().copied() else {
                return vec![Effect::DropFile];
            };
            let container = model.container(&owner);
            let mut upload = Upload {
                name: suggest_name(&original),
                original,
                size,
                problem: None,
                stage: UploadStage::Chosen,
                sha256: None,
            };
            upload.problem = upload_problem(&container, &upload);
            model.pod.upload = Some(upload);
            model.banner = None;
            Vec::new()
        }
        Msg::UploadCancel => {
            model.pod.upload = None;
            vec![Effect::DropFile]
        }
        Msg::UploadStart => {
            let Some(upload) = &mut model.pod.upload else {
                return Vec::new();
            };
            if upload.problem.is_some() || upload.stage != UploadStage::Chosen {
                return Vec::new();
            }
            if upload.sha256.is_some() {
                return send_upload(model, Precondition::CreateOnly);
            }
            upload.stage = UploadStage::Hashing(0);
            vec![Effect::HashChosenFile]
        }
        Msg::HashProgress(done) => {
            if let Some(upload) = &mut model.pod.upload {
                if matches!(upload.stage, UploadStage::Hashing(_)) {
                    upload.stage = UploadStage::Hashing(done);
                }
            }
            Vec::new()
        }
        Msg::FileHashed(digest) => {
            let Some(upload) = &mut model.pod.upload else {
                return Vec::new();
            };
            if !matches!(upload.stage, UploadStage::Hashing(_)) {
                return Vec::new();
            }
            if let Some(digest) = digest.and_then(|hex| hex.parse::<Sha256Digest>().ok()) {
                upload.sha256 = Some(digest);
                send_upload(model, Precondition::CreateOnly)
            } else {
                upload.stage = UploadStage::Chosen;
                model.error("The file could not be read from this device.");
                Vec::new()
            }
        }
        Msg::UploadReplace => {
            let exists = model
                .pod
                .upload
                .as_ref()
                .is_some_and(|upload| upload.stage == UploadStage::Exists);
            if exists {
                send_upload(model, Precondition::None)
            } else {
                Vec::new()
            }
        }
        Msg::NewFolder => {
            let Some(owner) = model.session.member().copied() else {
                return Vec::new();
            };
            let container = model.container(&owner);
            match folder_target(&container, model.pod.folder_name.trim()) {
                Ok(folder) => {
                    let root = PodPath::pod_root(&owner);
                    let relative = folder.as_str()[root.as_str().len()..].to_owned();
                    vec![Effect::SetRoute(Route::Pod(relative))]
                }
                Err(problem) => {
                    model.pod.folder_problem = Some(problem.to_string());
                    Vec::new()
                }
            }
        }
        Msg::Download(path) => {
            if model.pod.busy.is_some() || model.session.member().is_none() {
                return Vec::new();
            }
            model.pod.busy = Some(path.clone());
            model.banner = None;
            let request = Request::fetch_blob(&path, MAX_DOWNLOAD_BYTES);
            vec![Effect::send(Tag::Download(path), request)]
        }
        Msg::OpenPreview(path) => {
            if model.pod.busy.is_some() || model.session.member().is_none() {
                return Vec::new();
            }
            model.pod.busy = Some(path.clone());
            model.pod.preview = None;
            model.banner = None;
            let request = Request::fetch_blob(&path, MAX_PREVIEW_IMAGE_BYTES);
            vec![Effect::DropBlob, Effect::send(Tag::Preview(path), request)]
        }
        Msg::PreviewText(text, truncated) => {
            if let Some(path) = model.pod.busy.take() {
                model.pod.preview = Some(Preview::Text {
                    name: last_segment(&path),
                    text,
                    truncated,
                });
            }
            vec![Effect::DropBlob]
        }
        Msg::ClosePreview => {
            model.pod.preview = None;
            vec![Effect::DropBlob]
        }
        Msg::AskDelete(path) => {
            if !path.is_container() && !path.is_acl() {
                model.pod.deleting = Some(path);
            }
            Vec::new()
        }
        Msg::CancelDelete => {
            model.pod.deleting = None;
            Vec::new()
        }
        Msg::ConfirmDelete => {
            let Some(path) = model.pod.deleting.take() else {
                return Vec::new();
            };
            if model.pod.busy.is_some() || model.session.member().is_none() {
                return Vec::new();
            }
            model.pod.busy = Some(path.clone());
            let request = Request::delete(&path);
            vec![Effect::send(Tag::Delete(path), request)]
        }
        Msg::PublishProfile => {
            let Some(owner) = model.session.member().copied() else {
                return Vec::new();
            };
            if model.profile.publishing {
                return Vec::new();
            }
            match (&model.profile.card, &model.profile.acl) {
                (Load::Ready(CardState::Missing), _) => {
                    model.profile.publishing = true;
                    vec![write_card(Purpose::Profile, &owner)]
                }
                (
                    Load::Ready(CardState::Standard | CardState::NamesOwner),
                    Load::Ready(AclState::Missing),
                ) => {
                    model.profile.publishing = true;
                    vec![write_acl(Purpose::Profile, &owner)]
                }
                _ => Vec::new(),
            }
        }
        Msg::AskReplaceCard => {
            model.profile.confirm_replace =
                matches!(model.profile.card, Load::Ready(CardState::Conflict(_)));
            Vec::new()
        }
        Msg::CancelReplaceCard => {
            model.profile.confirm_replace = false;
            Vec::new()
        }
        Msg::ConfirmReplaceCard => {
            let Some(owner) = model.session.member().copied() else {
                return Vec::new();
            };
            if !model.profile.confirm_replace || model.profile.publishing {
                return Vec::new();
            }
            model.profile.confirm_replace = false;
            let Some(etag) = model.profile.etag.clone() else {
                model.error(
                    "The pod server sent no version tag for the card, so it cannot be replaced \
                     without risking a change made meanwhile. Nothing was written.",
                );
                return Vec::new();
            };
            model.profile.publishing = true;
            vec![Effect::send(
                Tag::Card(Purpose::Profile, CardStep::ReplaceCard),
                Request::put_bytes(
                    &profile_card_path(&owner),
                    profile_card(&owner).into_bytes(),
                    PROFILE_CONTENT_TYPE,
                    Precondition::IfMatch(etag),
                ),
            )]
        }
        Msg::JoinStart => join_start(model),
        Msg::JoinResume => {
            if !matches!(model.session, Session::Pending(_)) {
                return Vec::new();
            }
            model.join.resume_asked = true;
            model.banner = None;
            if matches!(model.route, Route::Join(_)) {
                // Already on the join screen: the notice may still be on
                // its way, and its arrival then continues.
                model.resume_join()
            } else {
                vec![Effect::SetRoute(Route::Join(None))]
            }
        }
        Msg::JoinCheck => {
            if model.session.key().is_none()
                || !matches!(model.join.stage, JoinStage::Stalled | JoinStage::Lost)
            {
                return Vec::new();
            }
            model.join.stage = JoinStage::Waiting;
            model.join.polls = MAX_AUTO_POLLS;
            model.banner = None;
            vec![Effect::send(Tag::Operation, Request::operation())]
        }
        Msg::JoinPoll => {
            if model.join.stage != JoinStage::Waiting {
                return Vec::new();
            }
            vec![Effect::send(Tag::Operation, Request::operation())]
        }
        Msg::RetryCard(purpose) => match model.session.key().copied() {
            Some(owner) => vec![read_card(purpose, &owner)],
            None => Vec::new(),
        },
        Msg::OpenInstallation(id) => {
            if model.session.member().is_none() {
                return Vec::new();
            }
            model.apps.open = Some(InstallationDetail {
                id,
                jobs: Load::Loading,
                cleanup_pending: Vec::new(),
            });
            vec![Effect::send(Tag::Jobs(id), Request::jobs(&id))]
        }
        Msg::CloseInstallation => {
            model.apps.open = None;
            Vec::new()
        }
        Msg::Run(id) => {
            if model.apps.busy || model.session.member().is_none() {
                return Vec::new();
            }
            let Ok(period) = model.apps.period.trim().parse::<u64>() else {
                model.error("Give the period to run as a whole number, such as 12.");
                return Vec::new();
            };
            model.apps.busy = true;
            model.banner = None;
            let request = Request::run(&id, operation_id(&env.random), period);
            vec![Effect::send(Tag::Run(id), request)]
        }
        Msg::AskWithdraw(id) => {
            model.apps.confirm_withdraw = Some(id);
            Vec::new()
        }
        Msg::CancelWithdraw => {
            model.apps.confirm_withdraw = None;
            Vec::new()
        }
        Msg::ConfirmWithdraw => {
            let Some(id) = model.apps.confirm_withdraw.take() else {
                return Vec::new();
            };
            if model.apps.busy || model.session.member().is_none() {
                return Vec::new();
            }
            model.apps.busy = true;
            model.banner = None;
            let request = Request::withdraw(&id, operation_id(&env.random));
            vec![Effect::send(Tag::Withdraw(id), request)]
        }
        Msg::Resume(id) => {
            if model.apps.busy || model.session.member().is_none() {
                return Vec::new();
            }
            model.apps.busy = true;
            model.banner = None;
            let request = Request::resume(&id, operation_id(&env.random));
            vec![Effect::send(Tag::Resume(id), request)]
        }
    }
}

fn last_segment(path: &PodPath) -> String {
    let text = path.as_str().trim_end_matches('/');
    text.rsplit('/').next().unwrap_or(text).to_owned()
}

/// Why the chosen file cannot be sent as it stands.
fn upload_problem(container: &PodPath, upload: &Upload) -> Option<String> {
    if upload.size > MAX_UPLOAD_BYTES {
        return Some(format!(
            "This file is {}. This page uploads at most {}; use `stratum pod put` for a larger \
             one.",
            format::bytes(upload.size),
            format::bytes(MAX_UPLOAD_BYTES)
        ));
    }
    upload_target(container, &upload.name)
        .err()
        .map(|problem| problem.to_string())
}

fn send_upload(model: &mut Model, precondition: Precondition) -> Vec<Effect> {
    let Some(owner) = model.session.member().copied() else {
        return Vec::new();
    };
    let container = model.container(&owner);
    let Some(upload) = &mut model.pod.upload else {
        return Vec::new();
    };
    let (Ok(path), Some(sha256)) = (upload_target(&container, &upload.name), upload.sha256) else {
        return Vec::new();
    };
    upload.stage = UploadStage::Sending;
    model.banner = None;
    let request = Request::put_file(&path, sha256, content_type_for(&upload.name), precondition);
    vec![Effect::send(Tag::Upload(path), request)]
}

fn write_card(purpose: Purpose, owner: &DidNostr) -> Effect {
    Effect::send(
        Tag::Card(purpose, CardStep::WriteCard),
        Request::put_bytes(
            &profile_card_path(owner),
            profile_card(owner).into_bytes(),
            PROFILE_CONTENT_TYPE,
            Precondition::CreateOnly,
        ),
    )
}

fn write_acl(purpose: Purpose, owner: &DidNostr) -> Effect {
    Effect::send(
        Tag::Card(purpose, CardStep::WriteAcl),
        Request::put_bytes(
            &card_acl_path(owner),
            profile_acl(owner).into_bytes(),
            PROFILE_CONTENT_TYPE,
            Precondition::CreateOnly,
        ),
    )
}

fn join_start(model: &mut Model) -> Vec<Effect> {
    let (Some(subject), Some(notice)) = (model.session.key().copied(), model.join.notice.ready())
    else {
        return Vec::new();
    };
    if !matches!(model.session, Session::NotMember(_)) || model.join.stage != JoinStage::Idle {
        return Vec::new();
    }
    let Ok(invitation) = parse_invitation(&model.join.invitation) else {
        model.error(crate::join::InvitationProblem.to_string());
        return Vec::new();
    };
    let claim = AdmissionClaim::new(AdmissionFields {
        node: notice.node,
        subject,
        invitation,
        notice_sha256: admission_notice_v1_sha256(),
    });
    model.join.stage = JoinStage::Redeeming;
    model.banner = None;
    vec![Effect::send(Tag::Redeem, Request::redeem(&claim))]
}

/// Acts on the membership as the node now reports it.
fn advance(model: &mut Model, body: &[u8]) -> Vec<Effect> {
    let Some(key) = model.session.key().copied() else {
        return Vec::new();
    };
    let Some(operation) = parse_operation(body) else {
        model.join.stage = JoinStage::Lost;
        model.fail(&Failure::Unreadable("it is not a membership"), Intent::Read);
        return Vec::new();
    };
    if let Err(problem) = check_operation(&operation, &key, &model.origin) {
        model.join.stage = JoinStage::Idle;
        model.error(problem.to_string());
        return Vec::new();
    }
    if !operation.operation_id.is_empty() {
        model.join.operation_id = Some(operation.operation_id);
    }
    model.join.last_error = operation.last_error;
    match operation.state {
        MemberState::Reserved => {
            model.session = Session::Pending(key);
            if model.join.polls >= MAX_AUTO_POLLS {
                model.join.stage = JoinStage::Stalled;
                return Vec::new();
            }
            let delay = POLL_DELAYS_MS
                .get(usize::try_from(model.join.polls).unwrap_or(usize::MAX))
                .copied()
                .unwrap_or(CARD_RETRY_DELAY_MS);
            model.join.polls += 1;
            model.join.stage = JoinStage::Waiting;
            vec![Effect::After(delay, Box::new(Msg::JoinPoll))]
        }
        MemberState::Provisioned => {
            model.session = Session::Pending(key);
            model.join.stage = JoinStage::Profile;
            model.profile = Profile {
                card: Load::Loading,
                ..Profile::default()
            };
            vec![read_card(Purpose::Join, &key)]
        }
        MemberState::Active => joined(model, key),
        MemberState::Suspended => {
            model.session = Session::Suspended(key);
            model.join.stage = JoinStage::Idle;
            Vec::new()
        }
        MemberState::Cancelled => {
            model.session = Session::NotMember(key);
            model.join.stage = JoinStage::Idle;
            model.error(
                "The administrator cancelled this membership. Ask them for a new invitation.",
            );
            Vec::new()
        }
        _ => {
            model.session = Session::NotMember(key);
            model.join.stage = JoinStage::Idle;
            model
                .error("The administrator removed this membership. Ask them for a new invitation.");
            Vec::new()
        }
    }
}

fn joined(model: &mut Model, key: DidNostr) -> Vec<Effect> {
    model.session = Session::Member(key);
    model.join = Join {
        stage: JoinStage::Done,
        notice: std::mem::take(&mut model.join.notice),
        ..Join::default()
    };
    model.info("You have joined this node. This is your pod.");
    vec![Effect::SetRoute(Route::Pod(String::new()))]
}

/// Sends the confirmation that ends a join.
fn confirm(model: &mut Model) -> Vec<Effect> {
    let (Some(notice), Some(operation_id)) = (
        model.join.notice.ready(),
        model.join.operation_id.as_deref(),
    ) else {
        model.join.stage = JoinStage::Lost;
        model.error("The node's notice or the membership's operation is missing. Check again.");
        return Vec::new();
    };
    let request = Request::confirm(&notice.node, operation_id);
    model.join.stage = JoinStage::Confirming;
    vec![Effect::send(Tag::Confirm, request)]
}

/// Ends the card steps for `purpose`.
fn card_done(model: &mut Model, purpose: Purpose) -> Vec<Effect> {
    let was_publishing = std::mem::take(&mut model.profile.publishing);
    match purpose {
        Purpose::Join => confirm(model),
        Purpose::Profile => {
            if was_publishing {
                model.info("Your profile card is published.");
            }
            Vec::new()
        }
    }
}

/// Stops the card steps on a failure.
fn card_failed(model: &mut Model, purpose: Purpose) {
    model.profile.publishing = false;
    if purpose == Purpose::Join {
        model.join.stage = JoinStage::Lost;
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one arm per step of the same procedure `stratum profile init` follows"
)]
fn respond_card(
    model: &mut Model,
    purpose: Purpose,
    step: CardStep,
    result: Result<Reply, Failure>,
) -> Vec<Effect> {
    let Some(owner) = model.session.key().copied() else {
        return Vec::new();
    };
    let intent = match step {
        CardStep::ReadCard | CardStep::ReadAcl => Intent::Read,
        CardStep::WriteCard | CardStep::ReplaceCard | CardStep::WriteAcl => Intent::Write,
    };
    let reply = match result {
        Ok(reply) => reply,
        Err(failure) => {
            card_failed(model, purpose);
            match step {
                CardStep::ReadCard => {
                    model.profile.card = Load::Failed(describe(&failure, Intent::Read));
                }
                CardStep::ReadAcl => {
                    model.profile.acl = Load::Failed(describe(&failure, Intent::Read));
                }
                _ => {}
            }
            model.fail(&failure, intent);
            return Vec::new();
        }
    };
    let auto = purpose == Purpose::Join || model.profile.publishing;
    match step {
        CardStep::ReadCard => {
            if !(reply.is_success() || reply.status == 404) {
                // The gate hears of a new member a moment after the
                // controller does; until then it answers 403.
                let lagging = purpose == Purpose::Join
                    && reply.status == 403
                    && reply.refusal().is("forbidden")
                    && model.profile.retries < MAX_CARD_RETRIES;
                if lagging {
                    model.profile.retries += 1;
                    return vec![Effect::After(
                        CARD_RETRY_DELAY_MS,
                        Box::new(Msg::RetryCard(purpose)),
                    )];
                }
                card_failed(model, purpose);
                model.profile.card =
                    Load::Failed(describe(&Failure::Refused(reply.refusal()), Intent::Read));
                model.refuse(&reply, Intent::Read);
                return Vec::new();
            }
            let state = assess_card(
                reply.status,
                reply.content_type.as_deref(),
                &reply.body,
                &owner,
                &public_card_url(&model.origin, &owner),
            );
            model.profile.etag.clone_from(&reply.etag);
            model.profile.card_text = (reply.status != 404)
                .then(|| std::str::from_utf8(&reply.body).ok())
                .flatten()
                .map(|text| text.chars().take(MAX_CARD_TEXT_BYTES).collect());
            model.profile.card = Load::Ready(state.clone());
            match state {
                CardState::Missing if auto => vec![write_card(purpose, &owner)],
                // An unknown card is not this page's to publish: the rules
                // beside it are left unread, as the client leaves them.
                CardState::Conflict(_) => card_done(model, purpose),
                _ => {
                    model.profile.acl = Load::Loading;
                    vec![Effect::send(
                        Tag::Card(purpose, CardStep::ReadAcl),
                        Request::read(&card_acl_path(&owner)),
                    )]
                }
            }
        }
        CardStep::WriteCard | CardStep::ReplaceCard => {
            if reply.status == 412 {
                // Someone else wrote it first, or it changed: read it again
                // and judge what is there now.
                if step == CardStep::ReplaceCard {
                    model.profile.publishing = false;
                    model.error(
                        "The card changed while it was being replaced. Nothing was written.",
                    );
                }
                model.profile.card = Load::Loading;
                return vec![read_card(purpose, &owner)];
            }
            if !reply.is_success() {
                card_failed(model, purpose);
                model.refuse(&reply, Intent::Write);
                return Vec::new();
            }
            model.profile.card = Load::Ready(CardState::Standard);
            model.profile.card_text = Some(profile_card(&owner));
            model.profile.etag = reply.etag;
            model.profile.publishing = true;
            model.profile.acl = Load::Loading;
            vec![Effect::send(
                Tag::Card(purpose, CardStep::ReadAcl),
                Request::read(&card_acl_path(&owner)),
            )]
        }
        CardStep::ReadAcl => {
            if !(reply.is_success() || reply.status == 404) {
                card_failed(model, purpose);
                model.profile.acl =
                    Load::Failed(describe(&Failure::Refused(reply.refusal()), Intent::Read));
                model.refuse(&reply, Intent::Read);
                return Vec::new();
            }
            let state = assess_acl(reply.status, &reply.body, &owner);
            model.profile.acl = Load::Ready(state);
            if state == AclState::Missing && auto {
                return vec![write_acl(purpose, &owner)];
            }
            card_done(model, purpose)
        }
        CardStep::WriteAcl => {
            if reply.status == 412 {
                model.profile.acl = Load::Loading;
                model.profile.publishing = false;
                return vec![Effect::send(
                    Tag::Card(purpose, CardStep::ReadAcl),
                    Request::read(&card_acl_path(&owner)),
                )];
            }
            if !reply.is_success() {
                card_failed(model, purpose);
                model.refuse(&reply, Intent::Write);
                return Vec::new();
            }
            model.profile.acl = Load::Ready(AclState::Standard);
            card_done(model, purpose)
        }
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one arm per kind of answer; each is short and they share no state"
)]
fn respond(model: &mut Model, tag: Tag, result: Result<Reply, Failure>, env: &Env) -> Vec<Effect> {
    let _ = env;
    match tag {
        Tag::Membership => respond_membership(model, result),
        Tag::Notice => {
            model.join.notice = match result {
                Ok(reply) if reply.is_success() => match check_notice(&reply.body, &model.origin) {
                    Ok(notice) => Load::Ready(notice),
                    Err(problem) => Load::Failed(problem.to_string()),
                },
                Ok(reply) => {
                    Load::Failed(describe(&Failure::Refused(reply.refusal()), Intent::Read))
                }
                Err(failure) => Load::Failed(describe(&failure, Intent::Read)),
            };
            model.resume_join()
        }
        Tag::Redeem => match result {
            Ok(reply) if reply.is_success() => {
                model.join.polls = 0;
                advance(model, &reply.body)
            }
            Ok(reply) => {
                model.join.stage = JoinStage::Idle;
                model.refuse(&reply, Intent::Write);
                Vec::new()
            }
            Err(Failure::Network) => {
                model.join.stage = JoinStage::Lost;
                model.error(
                    "The answer to the redemption was lost on the way. The node may or may not \
                     have accepted the invitation, so it has not been sent again. Check how the \
                     membership stands.",
                );
                Vec::new()
            }
            Err(failure) => {
                model.join.stage = JoinStage::Idle;
                model.fail(&failure, Intent::Write);
                Vec::new()
            }
        },
        Tag::Operation => match result {
            Ok(reply) if reply.is_success() => advance(model, &reply.body),
            Ok(reply) => {
                model.join.stage = JoinStage::Stalled;
                let refusal = reply.refusal();
                if matches!(reply.status, 403 | 404) && !refusal.is("suspended") {
                    // No membership: the redemption did not happen.
                    model.join.stage = JoinStage::Idle;
                    if let Some(key) = model.session.key().copied() {
                        model.session = Session::NotMember(key);
                    }
                    model.error("This key holds no membership here. The invitation was not used.");
                } else {
                    model.fail(&Failure::Refused(refusal), Intent::Read);
                }
                Vec::new()
            }
            Err(failure) => {
                model.join.stage = JoinStage::Stalled;
                model.fail(&failure, Intent::Read);
                Vec::new()
            }
        },
        Tag::Confirm => match result {
            Ok(reply) if reply.is_success() => {
                let confirmed = parse_operation(&reply.body).filter(|operation| {
                    operation.state == MemberState::Active
                        && model.session.key().is_some_and(|key| {
                            check_operation(operation, key, &model.origin).is_ok()
                        })
                });
                if let (Some(_), Some(key)) = (confirmed, model.session.key().copied()) {
                    joined(model, key)
                } else {
                    model.join.stage = JoinStage::Lost;
                    model.fail(
                        &Failure::Unreadable("it does not confirm this membership as active"),
                        Intent::Read,
                    );
                    Vec::new()
                }
            }
            Ok(reply) => {
                model.join.stage = JoinStage::Lost;
                model.refuse(&reply, Intent::Write);
                Vec::new()
            }
            Err(failure) => {
                model.join.stage = JoinStage::Lost;
                model.fail(&failure, Intent::Write);
                Vec::new()
            }
        },
        Tag::Card(purpose, step) => respond_card(model, purpose, step, result),
        Tag::Listing(path) => {
            if model.route != Route::Pod(path.clone()) {
                return Vec::new();
            }
            let Some(owner) = model.session.member().copied() else {
                return Vec::new();
            };
            let container = model.container(&owner);
            model.pod.listing = match result {
                Ok(reply) if reply.is_success() => {
                    match Listing::parse(&model.origin, &container, &reply.body) {
                        Some(listing) => Load::Ready(listing),
                        None => Load::Failed(describe(
                            &Failure::Unreadable("it is not a container listing"),
                            Intent::Read,
                        )),
                    }
                }
                Ok(reply) if reply.status == 404 && !path.is_empty() => {
                    model.pod.missing = true;
                    Load::Ready(Listing::default())
                }
                Ok(reply) => {
                    let failure = Failure::Refused(reply.refusal());
                    model.fail(&failure, Intent::Read);
                    Load::Failed(describe(&failure, Intent::Read))
                }
                Err(failure) => {
                    model.fail(&failure, Intent::Read);
                    Load::Failed(describe(&failure, Intent::Read))
                }
            };
            Vec::new()
        }
        Tag::Download(path) => {
            release(model, &path);
            match result {
                Ok(reply) if reply.is_success() => vec![Effect::SaveBlob(last_segment(&path))],
                Ok(reply) => {
                    model.refuse(&reply, Intent::Read);
                    vec![Effect::DropBlob]
                }
                Err(failure) => {
                    model.fail(&failure, Intent::Read);
                    vec![Effect::DropBlob]
                }
            }
        }
        Tag::Preview(path) => match result {
            Ok(reply) if reply.is_success() => {
                let size = reply.blob_size.unwrap_or(0);
                match preview_for(reply.content_type.as_deref(), size) {
                    // `busy` stays set until the text arrives.
                    PreviewKind::Text => vec![Effect::ReadBlobText(MAX_PREVIEW_TEXT_BYTES)],
                    PreviewKind::Image(media_type) => {
                        release(model, &path);
                        model.pod.preview = Some(Preview::Image {
                            name: last_segment(&path),
                        });
                        vec![Effect::ShowImage(media_type)]
                    }
                    PreviewKind::None => {
                        release(model, &path);
                        model.info(
                            "This kind of file is not shown in the page. Download it instead.",
                        );
                        vec![Effect::DropBlob]
                    }
                }
            }
            Ok(reply) => {
                release(model, &path);
                model.refuse(&reply, Intent::Read);
                vec![Effect::DropBlob]
            }
            Err(failure) => {
                release(model, &path);
                if failure == Failure::TooLarge {
                    model.info("This file is too large to show in the page. Download it instead.");
                } else {
                    model.fail(&failure, Intent::Read);
                }
                vec![Effect::DropBlob]
            }
        },
        Tag::Upload(path) => {
            let name = last_segment(&path);
            match result {
                Ok(reply) if reply.is_success() => {
                    let size = model.pod.upload.take().map_or(0, |upload| upload.size);
                    let mut effects = model.enter();
                    model.info(format!("Uploaded {name} ({}).", format::bytes(size)));
                    effects.push(Effect::DropFile);
                    effects
                }
                Ok(reply) if reply.status == 412 => {
                    if let Some(upload) = &mut model.pod.upload {
                        upload.stage = UploadStage::Exists;
                    }
                    Vec::new()
                }
                Ok(reply) => {
                    reset_upload(model);
                    model.refuse(&reply, Intent::Write);
                    Vec::new()
                }
                Err(failure) => {
                    reset_upload(model);
                    model.fail(&failure, Intent::Write);
                    Vec::new()
                }
            }
        }
        Tag::Delete(path) => {
            release(model, &path);
            let name = last_segment(&path);
            match result {
                Ok(reply) if reply.is_success() || reply.status == 404 => {
                    let effects = model.enter();
                    model.info(format!("Deleted {name}."));
                    effects
                }
                Ok(reply) => {
                    model.refuse(&reply, Intent::Write);
                    Vec::new()
                }
                Err(failure) => {
                    model.fail(&failure, Intent::Write);
                    Vec::new()
                }
            }
        }
        Tag::Catalogue => {
            model.apps.catalogue = load(model, result, tenant::parse_catalogue);
            Vec::new()
        }
        Tag::Installations => {
            let owner = model.session.member().copied();
            model.apps.installations = load(model, result, |body| match owner {
                Some(owner) => tenant::parse_installations(body, &owner),
                None => Err(tenant::ParseAnswerError::NotTheOneAsked),
            });
            Vec::new()
        }
        Tag::Installation(id) => {
            let owner = model.session.member().copied();
            let view = load(model, result, |body| match owner {
                Some(owner) => tenant::parse_installation(body, &id, &owner),
                None => Err(tenant::ParseAnswerError::NotTheOneAsked),
            });
            if let (Load::Ready(view), Load::Ready(list)) = (view, &mut model.apps.installations) {
                match list.iter_mut().find(|entry| entry.installation == id) {
                    Some(entry) => *entry = view,
                    None => list.push(view),
                }
            }
            Vec::new()
        }
        Tag::Jobs(id) => {
            let jobs = load(model, result, |body| tenant::parse_jobs(body, &id));
            if let Some(detail) = model.apps.open.as_mut().filter(|detail| detail.id == id) {
                detail.jobs = jobs;
            }
            Vec::new()
        }
        Tag::Run(id) => {
            model.apps.busy = false;
            match action(model, result, tenant::parse_run) {
                Some(answer) => {
                    model.info(format!("Job {} is {}.", answer.job, answer.state));
                    refresh_installation(model, id)
                }
                None => Vec::new(),
            }
        }
        Tag::Withdraw(id) => {
            model.apps.busy = false;
            match action(model, result, tenant::parse_withdraw) {
                Some(answer) => {
                    let pending: Vec<String> = answer
                        .cleanup_pending
                        .iter()
                        .map(ToString::to_string)
                        .collect();
                    model.info(if pending.is_empty() {
                        "Withdrawn. Its key is disabled and its jobs stop.".to_owned()
                    } else {
                        "Withdrawn. Its key is disabled and its jobs stop. Its entry in your \
                         folders' access rules is still to be removed; see below."
                            .to_owned()
                    });
                    model.apps.open = Some(InstallationDetail {
                        id,
                        jobs: Load::Loading,
                        cleanup_pending: pending,
                    });
                    refresh_installation(model, id)
                }
                None => Vec::new(),
            }
        }
        Tag::Resume(id) => {
            model.apps.busy = false;
            match action(model, result, |body| {
                serde_json::from_slice::<stratum_node_core::ResumeInstallationResponse>(body)
                    .map_err(|_| tenant::ParseAnswerError::Shape)
            }) {
                Some(answer) => {
                    model.info(format!("The installation's key is now {}.", answer.keys));
                    refresh_installation(model, id)
                }
                None => Vec::new(),
            }
        }
    }
}

/// Clears the busy mark when it is for `path`.
fn release(model: &mut Model, path: &PodPath) {
    if model.pod.busy.as_ref() == Some(path) {
        model.pod.busy = None;
    }
}

/// Puts the chosen file back to its first stage after a failed send.
fn reset_upload(model: &mut Model) {
    if let Some(upload) = &mut model.pod.upload {
        upload.stage = UploadStage::Chosen;
    }
}

/// Reads a `GET` answer into a [`Load`], reporting a failure once.
fn load<T>(
    model: &mut Model,
    result: Result<Reply, Failure>,
    parse: impl FnOnce(&[u8]) -> Result<T, tenant::ParseAnswerError>,
) -> Load<T> {
    let failure = match result {
        Ok(reply) if reply.is_success() => match parse(&reply.body) {
            Ok(value) => return Load::Ready(value),
            Err(err) => Failure::Unreadable(err.as_str()),
        },
        Ok(reply) => Failure::Refused(reply.refusal()),
        Err(failure) => failure,
    };
    model.fail(&failure, Intent::Read);
    Load::Failed(describe(&failure, Intent::Read))
}

/// Reads the answer to an installation action, reporting a failure.
fn action<T>(
    model: &mut Model,
    result: Result<Reply, Failure>,
    parse: impl FnOnce(&[u8]) -> Result<T, tenant::ParseAnswerError>,
) -> Option<T> {
    let failure = match result {
        Ok(reply) if reply.is_success() => match parse(&reply.body) {
            Ok(value) => return Some(value),
            Err(err) => Failure::Unreadable(err.as_str()),
        },
        Ok(reply) => Failure::Refused(reply.refusal()),
        Err(failure) => failure,
    };
    model.fail(&failure, Intent::Write);
    None
}

/// Fetches one installation again, and its jobs when it is open.
fn refresh_installation(model: &Model, id: InstallationId) -> Vec<Effect> {
    let mut effects = vec![Effect::send(
        Tag::Installation(id),
        Request::installation(&id),
    )];
    if model
        .apps
        .open
        .as_ref()
        .is_some_and(|detail| detail.id == id)
    {
        effects.push(Effect::send(Tag::Jobs(id), Request::jobs(&id)));
    }
    effects
}

fn respond_membership(model: &mut Model, result: Result<Reply, Failure>) -> Vec<Effect> {
    let Session::Checking(key) = model.session else {
        return Vec::new();
    };
    match result {
        Ok(reply) if reply.is_success() => {
            let Some(operation) = parse_operation(&reply.body) else {
                model.session = Session::Unknown(
                    key,
                    describe(&Failure::Unreadable("it is not a membership"), Intent::Read),
                );
                return Vec::new();
            };
            if let Err(problem) = check_operation(&operation, &key, &model.origin) {
                model.session = Session::Unknown(key, problem.to_string());
                return Vec::new();
            }
            match operation.state {
                MemberState::Active => {
                    model.session = Session::Member(key);
                    if matches!(model.route, Route::Join(_)) {
                        model.info("This key is already a member here.");
                        return vec![Effect::SetRoute(Route::Pod(String::new()))];
                    }
                    model.enter()
                }
                // A membership left half done. Finishing it writes to the
                // pod, so the page says how it stands and waits to be asked
                // (`Msg::JoinResume`): nothing more is signed by itself.
                MemberState::Reserved | MemberState::Provisioned => {
                    model.session = Session::Pending(key);
                    model.join.stage = JoinStage::Idle;
                    Vec::new()
                }
                MemberState::Suspended => {
                    model.session = Session::Suspended(key);
                    Vec::new()
                }
                // An ended membership is not a membership: the key may hold
                // a new invitation, and the node decides when it is used.
                _ => {
                    model.session = Session::NotMember(key);
                    Vec::new()
                }
            }
        }
        Ok(reply) => {
            let refusal = reply.refusal();
            model.session = if refusal.is("suspended") {
                Session::Suspended(key)
            } else if matches!(reply.status, 403 | 404) {
                // A valid signature from a key the node does not know.
                Session::NotMember(key)
            } else {
                Session::Unknown(key, describe(&Failure::Refused(refusal), Intent::Read))
            };
            Vec::new()
        }
        Err(failure) => {
            model.session = match &failure {
                Failure::Locked(_) => Session::KeyRefused(KeyRefusal::Locked),
                Failure::Declined(_) => Session::KeyRefused(KeyRefusal::Declined),
                Failure::BadEvent(SignedEventProblem::OtherKey { .. }) => Session::SignedOut,
                _ => Session::Unknown(key, describe(&failure, Intent::Read)),
            };
            if !matches!(model.session, Session::Unknown(..)) {
                model.error(describe(&failure, Intent::Read));
            }
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests;
