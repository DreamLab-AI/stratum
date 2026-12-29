//! A named pipe is refused in time, and a stream that cannot be written does not panic.
use std::{fs, process::Command};
use stratum_safe_io::probe::{keeps_status, refuses, reports_lost_output, Fifo};

#[test]
fn pipes_and_lost_streams() {
    let pipe = Fifo::new("search-index.json");
    // A published build whose index is the pipe.
    let build = pipe.dir().join("build");
    fs::create_dir(&build).unwrap();
    std::os::unix::fs::symlink(pipe.dir(), build.join("api")).unwrap();
    let reply = pipe.dir().join("reply.json");
    fs::write(
        &reply,
        r#"{"grounding":"silent","source":"ontomark","generation":null,"result":[]}"#,
    )
    .unwrap();
    let ontology = |args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stratum-ontology"));
        command.args(args);
        command
    };
    let refused = "not a regular file";
    refuses(ontology(&["label"]).arg(pipe.path()), 1, refused);
    refuses(ontology(&["classes"]).arg(&build), 1, refused);
    reports_lost_output(ontology(&["label"]).arg(&reply), 1);
    keeps_status(&mut ontology(&["label", "/absent"]), 1);
}
