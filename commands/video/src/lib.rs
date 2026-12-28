//! Checks and frame-exact assembly for a local video edit.
//!
//! One program, `stratum-video`, carries ten tools; each is a module here.
//! All of them work on local files under one *production root*
//! ([`paths`]), start no program other than `ffmpeg` and `ffprobe`, and make
//! no network request.
//!
//! * [`scene_exchange`]: validate a software-independent scene and compile observed views.
//! * [`prompt_lint`]: static checks over film and performance plans before any render.
//! * [`windows`]: generation-window planner and chained checkpoint keys.
//! * [`cli::generation_cache`]: keep a generated file by the hash of its request.
//! * [`guide`]: decoded-clock and held-padding checks for guide video.
//! * [`review_cut`]: a fixed-clock diagnostic cut from hashed media.
//! * [`stitch`]: frame-exact stitch, copied audio and retake planning.
//! * [`seam_qa`]: measured seam checks against a local baseline.
//! * [`render_cache`]: complete render-cache assembly after a scoped edit.
//! * [`contract_check`]: a gate ledger with hash-backed evidence.
//!
//! Shared by them:
//!
//! * [`acceptance`]: receipts never back acceptance; calibrated claims are refused.
//! * [`clock`]: exact rational frame-clock arithmetic and duration policy.
//! * [`paths`]: production-root resolution and root-relative receipt paths.
//! * [`media`]: decoded frames, PCM and frame/packet hashes via ffmpeg raw pipes.
//! * [`jail`]: the one place ffmpeg and ffprobe are started, inside a sandbox.
pub mod acceptance;
pub mod cli;
pub mod clock;
pub mod contract_check;
pub mod guide;
pub mod jail;
pub mod media;
pub mod paths;
pub mod prompt_lint;
pub mod render_cache;
pub mod review_cut;
pub mod scene_exchange;
pub mod seam_qa;
pub mod stitch;
pub mod windows;
