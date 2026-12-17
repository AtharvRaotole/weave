# weave-mcp Streamable HTTP

`weave-mcp` still defaults to **stdio** MCP. Pass `--http` to serve the same
tools over [MCP Streamable HTTP](https://modelcontextprotocol.io/specification/2025-06-18/basic/transports#streamable-http)
so TypeScript, Go, Java, or any remote/sidecar client can call the Rust
check/plan/run/replay engine without FFI.

## Run

```bash
# Loopback (no auth required)
cargo run -p weave-mcp -- --http 127.0.0.1:8080

# Non-loopback requires a bearer token (fail-closed)
WEAVE_MCP_TOKEN=secret cargo run -p weave-mcp -- \
  --http 0.0.0.0:8080 --bearer-token secret

# Optional body budget (default 1 MiB)
cargo run -p weave-mcp -- --http 127.0.0.1:8080 --max-body-bytes 1048576
```

Endpoints:

| Method | Path | Purpose |
| --- | --- | --- |
| `POST` | `/mcp` | JSON-RPC requests and notifications |
| `DELETE` | `/mcp` | Close `Mcp-Session-Id` |
| `GET` | `/healthz` | Liveness (`{"status":"ok",...}`) |

Security defaults:

- Non-loopback binds without a token are **rejected** at startup unless you pass
  `--allow-unauthenticated-non-loopback` (insecure).
- When a token is configured, every request needs `Authorization: Bearer <token>`
  (constant-time compare). Missing/wrong token → `401`.
- Bodies larger than `--max-body-bytes` → `413`.
- `POST /mcp` requires `Content-Type: application/json`.

`initialize` returns an `Mcp-Session-Id` response header. Send it on later
requests. One-shot clients may omit it.

## Tools and plan schema

Same tools as stdio: `weave_check`, `weave_plan`, `weave_run`, `weave_replay`,
plus configured scripted/upstream tools.

`weave_plan` text ends with a **plan.v1** JSON object. Clients can generate
typed bindings from:

- `outputSchema` on `weave_plan` in `tools/list`
- MCP resource `weave://schemas/plan.v1.json` (`resources/list` / `resources/read`)
- Checked-in file `crates/weave-mcp/schemas/plan.v1.json`
- Rust helper `weave_mcp::plan_output_schema()`

## curl

```bash
# Health
curl -s http://127.0.0.1:8080/healthz

# Initialize (capture session id)
curl -sD - http://127.0.0.1:8080/mcp \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"curl","version":"0"}}}'

# Plan a script (replace SESSION)
curl -s http://127.0.0.1:8080/mcp \
  -H 'Content-Type: application/json' \
  -H 'Mcp-Session-Id: SESSION' \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"weave_plan","arguments":{"source":"print(1)\n"}}}'

# With bearer auth
curl -s http://127.0.0.1:8080/mcp \
  -H 'Authorization: Bearer secret' \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"ping"}'
```

## TypeScript (`fetch`)

```ts
const base = "http://127.0.0.1:8080";
const headers: Record<string, string> = {
  "Content-Type": "application/json",
  // Authorization: "Bearer secret",
};

async function rpc(method: string, params: unknown, id = 1, session?: string) {
  const res = await fetch(`${base}/mcp`, {
    method: "POST",
    headers: session ? { ...headers, "Mcp-Session-Id": session } : headers,
    body: JSON.stringify({ jsonrpc: "2.0", id, method, params }),
  });
  if (!res.ok) throw new Error(`${res.status} ${await res.text()}`);
  const nextSession = res.headers.get("Mcp-Session-Id") ?? session;
  return { session: nextSession, body: await res.json() };
}

const init = await rpc("initialize", {
  protocolVersion: "2025-06-18",
  capabilities: {},
  clientInfo: { name: "ts", version: "0" },
});
const session = init.session!;

const plan = await rpc(
  "tools/call",
  {
    name: "weave_plan",
    arguments: {
      source: 'for t in ["T-1", "T-2"]:\n    close(t)\n',
      tools: [
        {
          name: "close",
          effect: "reversible",
          arity: 1,
          behavior: "const",
          result: { t: "str", v: "closed" },
          writes: ["ticket:{0}"],
        },
      ],
    },
  },
  2,
  session,
);

const text: string = plan.body.result.content[0].text;
const planJson = JSON.parse(text.trim().split("\n").at(-1)!);
console.log(planJson.may_write, planJson.calls.length);
```

Official MCP TypeScript clients that speak Streamable HTTP can point at
`http://127.0.0.1:8080/mcp` the same way.

## Go

```go
package main

import (
	"bytes"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
)

func rpc(client *http.Client, url, session, token string, id int, method string, params any) (string, map[string]any, error) {
	payload, _ := json.Marshal(map[string]any{
		"jsonrpc": "2.0", "id": id, "method": method, "params": params,
	})
	req, _ := http.NewRequest(http.MethodPost, url, bytes.NewReader(payload))
	req.Header.Set("Content-Type", "application/json")
	if token != "" {
		req.Header.Set("Authorization", "Bearer "+token)
	}
	if session != "" {
		req.Header.Set("Mcp-Session-Id", session)
	}
	res, err := client.Do(req)
	if err != nil {
		return "", nil, err
	}
	defer res.Body.Close()
	body, _ := io.ReadAll(res.Body)
	if res.StatusCode != 200 {
		return "", nil, fmt.Errorf("status %d: %s", res.StatusCode, body)
	}
	var parsed map[string]any
	if err := json.Unmarshal(body, &parsed); err != nil {
		return "", nil, err
	}
	return res.Header.Get("Mcp-Session-Id"), parsed, nil
}

func main() {
	client := &http.Client{}
	url := "http://127.0.0.1:8080/mcp"
	session, init, err := rpc(client, url, "", "", 1, "initialize", map[string]any{
		"protocolVersion": "2025-06-18",
		"capabilities":    map[string]any{},
		"clientInfo":      map[string]any{"name": "go", "version": "0"},
	})
	if err != nil {
		panic(err)
	}
	fmt.Println("server", init["result"])

	_, plan, err := rpc(client, url, session, "", 2, "tools/call", map[string]any{
		"name": "weave_plan",
		"arguments": map[string]any{
			"source": "print(1)\n",
		},
	})
	if err != nil {
		panic(err)
	}
	fmt.Println(plan["result"])
}
```

## Stdio unchanged

Omit `--http` and `weave-mcp` speaks newline-delimited (or Content-Length)
JSON-RPC on stdin/stdout exactly as before.
