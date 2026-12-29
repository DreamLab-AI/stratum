# stratum-safe-io

A small library for two things a command-line tool gets wrong easily. The Rust commands in this directory build it from this tree. It provides no command of its own.

- **Opening a file somebody named.** A plain open of a named pipe that nobody writes to never returns, and a check of the name before the open does not help if the file is replaced in between. `open`, `read` and `read_to_string` look at the name, open without waiting, and check the file they have open. Anything but a regular file is refused with "not a regular file". Symbolic links are followed. `open_dir` does the same for a directory, and `create` for a file to be written: it makes the file or empties the one that is there, as `File::create` does, and refuses anything else.
- **Printing.** The standard library's `println!` and `eprintln!` panic when the stream cannot be written, and the panic's status, 101, replaces the tool's own. `out!` and `outln!` return an error instead, which the tool reports with its ordinary error status. `err!` and `errln!` drop a message that cannot be written, so the exit status stands.

What it does not do: it does not keep a path inside a directory, limit how much is read, or refuse a link. A command that needs those checks makes them itself.

It is not for a tool whose documented input is a pipe or a device such as `/dev/stdin`. The commands that read standard input take `-` for it and do not open it by name.

Three commands do not use it, because their source is built outside this tree, and carry the few lines themselves: `usage` and `generation-cache`, which are packed as standalone archives, and the `statcraft` runner, which is copied into another workspace.

## Tests

The `probe` feature adds the helpers the commands' tests use: a named pipe, a full and an unread stream, and a time limit on the program under test. It is a development dependency only.

```sh
cargo test --locked --manifest-path commands/safe-io/Cargo.toml
```
