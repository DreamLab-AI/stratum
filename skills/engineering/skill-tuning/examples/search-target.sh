#!/usr/bin/env bash
set -euo pipefail
cat >request.json
mkdir -p skills/example
jq -er .skill request.json >skills/example/SKILL.md
printf '%s\n' '[[skill]]' 'name = "example"' 'action = "keep"' 'class = "prompt"' >catalogue.toml
stratum-skills build --strict --source skills --catalogue catalogue.toml --out store >&2
jq -c '{jsonrpc:"2.0",id:1,method:"tools/call",params:{name:"skills_search",arguments:{query:.input,limit:1}}}' request.json |
    stratum-skills serve --store store |
    jq -ce 'select(.result.isError == false) | .result.content[0].text | fromjson | .results |
        {answer:{found:(.[0].name=="example")},trace:("First result " + (.[0].name // "none"))}'
