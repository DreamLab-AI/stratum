//! A named pipe is refused in time, and a stream that cannot be written does not panic.
use std::{fs, process::Command};
use stratum_safe_io::probe::{keeps_status, refuses, reports_lost_output, Fifo};

#[test]
fn a_named_pipe_is_refused_in_time() {
    let pipe = Fifo::new("pipe");
    let toprank = |args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stratum-toprank"));
        command.current_dir(pipe.dir()).args(args);
        command
    };
    let refused = "not a regular file";
    refuses(&mut toprank(&["report", "pipe", "out"]), 1, refused);
    let mut watch = toprank(&["watch", "site", "reports", "--previous", "pipe"]);
    watch.args(["--origin", "https://example.org", "--agent", "Crawler"]);
    refuses(watch.args(["--date", "2026-01-02"]), 1, refused);
}

#[test]
fn the_page_check_keeps_its_statuses() {
    let pipe = Fifo::new("page.html");
    let other = pipe.dir().join("other.html");
    fs::write(&other, "<script type=\"application/ld+json\">{</script>").unwrap();
    let page = || Command::new(env!("CARGO_BIN_EXE_stratum-page-evidence"));
    refuses(page().arg(pipe.path()), 2, "not a regular file");
    keeps_status(&mut page(), 2);
    keeps_status(page().arg("/absent"), 2);
    // 1 is a page with issues; a report that cannot be printed is 2.
    keeps_status(page().arg(&other), 1);
    reports_lost_output(page().arg(&other), 2);
}
