# Fixtures

`agy-mcp_config.json` is the file `agy` 1.5.20 itself writes to
`~/.gemini/config/mcp_config.json`. It was captured in a throwaway home by
running `agy mcp add` for a stdio server with arguments and an environment
variable (`fs-example`), a stdio server with neither (`bare-example`), an HTTP
server with a header (`web-example`) and an HTTP server with none
(`plain-example`). The names, URLs and values are invented. No login was
made and no model request was sent.

What it shows:

- Servers sit under `mcpServers`, keyed by name.
- A stdio server has `command`, and `args` and `env` only when given.
- An HTTP server has `serverUrl` (not `url` or `httpUrl`), and `headers` only
  when given. There is no `type` field.
- Every server has `disabled` (`false` when added).
- Keys are in alphabetical order, with two-space indentation.

The projector's unit tests compare what it writes against this shape. When
`agy` changes the format, recapture the file and update `agy_shape`.
- `agy mcp enable` after `disable` drops the `disabled` key; a fresh `add` writes `disabled: false`. Both mean enabled.
