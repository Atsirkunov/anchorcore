# AnchorCore — MCP Directory & Ecosystem Submission Pack (`R53.10`)

> Ready-to-paste metadata, manifests, install snippets, and checklists for submitting AnchorCore (`v1.9.0+`) to MCP registries, agent directories, and developer awesome lists — plus the 2-minute recipe for capturing a real Claude Code `/context` before/after screenshot.

---

## 1. Canonical Listing Copy (Reuse Across All Directories)

- **Name:** `AnchorCore`
- **Slug / ID:** `anchorcore` (Registry namespace: `io.github.atsirkunov/anchorcore` or `dev.anchorcore/anchorcore`)
- **Homepage:** `https://anchorcore.dev`
- **Repository:** `https://github.com/Atsirkunov/anchorcore`
- **Docs (MCP):** `https://github.com/Atsirkunov/anchorcore/blob/main/docs/mcp.md`
- **Releases:** `https://github.com/Atsirkunov/anchorcore/releases`
- **Container Image:** `ghcr.io/atsirkunov/anchorcore:team` (`linux/amd64`, `linux/arm64`)
- **Logo / OG Card:** `https://anchorcore.dev/favicon.svg` · `https://anchorcore.dev/og-card.png`
- **License:** Source-available (`LICENSE.md` — free for personal use + 30-day work evaluation; paid annual Pro Solo `$99/yr` and Team Self-Hosted `$490/yr` early-adopter flat up to 25 members with perpetual fallback)
- **Categories / Tags:** `search`, `rag`, `knowledge-base`, `local-first`, `sqlite`, `rust`, `developer-tools`, `documentation`, `privacy`, `mcp-read-only`

### Short Tagline (≤ 100 chars)
> Local SQLite+MCP search across repos, docs, GitHub, Notion, Confluence, Slack & trackers — exact line citations.

### Medium Description (1 paragraph, ~300 chars)
> AnchorCore is a local-first private AI search and cited context layer in one Rust binary + SQLite file. Index folders, Obsidian vaults, GitHub, Notion, Confluence, Slack, Google Drive, Jira, Linear, Miro, and any JSON API once — and expose 12 compact read-only MCP tools (2,425 schema tokens) with exact file/section/line provenance and an upstream `Sensitive` gate.

### Full Feature Bullets (Markdown)
- **One stable 12-tool MCP surface (2,425 schema tokens/turn):** Works over local `stdio` (`anchorcore mcp`) or Team Streamable HTTP (`POST /mcp` with revocable scoped `ac_tok_*` read-only API tokens). Supported one-click in Claude Code, Cursor, Codex, Windsurf, VS Code, Zed, and Antigravity.
- **10 live connectors + binary formats:** Folders/Obsidian, GitHub (PRs, Issues, Discussions, ADRs), Notion, Confluence, Slack (offline export ZIP or live Bot sync), Google Drive, Jira, Linear, Miro, and any JSON list API. Extracts adaptive PDF, `.docx`, `.pptx`, `.xlsx`, Markdown, HTML, code symbols, config keys, and draw.io/Excalidraw/Visio diagrams.
- **Measured token savings:** On our reproducible multi-silo benchmark (`scripts/bench_multisilo_agent.py --backend live-binary`), 1 local `search k=8` call cuts cumulative billed LLM input by **12.5× vs. eager 4-SaaS MCP fan-out** (`114.8k → 9.2k` tokens) and **3.0× even vs. oracle-routed 3-silo deferred tool search** (`27.2k → 9.2k`).
- **Upstream `Sensitive` gate:** Mark any source or individual document `Sensitive` — held back locally in Rust *before* an external coding agent or unapproved cloud LLM sees a title, path, or line (audited in `system_events`).
- **Zero-ops local or VPC deployment:** Single native binary (macOS notarized DMG, Windows, Linux) or 1-container Team Docker image with built-in `candle` f16 `nomic-embed-text v1.5` embedder and zero telemetry.

### Complete 12-Tool Read-Only Surface
| Tool | Purpose |
| :--- | :--- |
| `search` | Hybrid RRF search (hierarchical TOC + identifier-split FTS5 + pre-normalized vectors) returning compact line-cited passages |
| `ask` | Composed cited answer (model mode) or zero-LLM `agent_compose` evidence bundle (agent mode) |
| `decisions` | Structured decision log (`accepted`/`superseded`/`proposed`/etc.) with inverse supersession links |
| `actions` | Open/done/overdue action items extracted from document structure with owners and due dates |
| `list_items` | Browse indexed items by `path_prefix` or `source_id` (metadata only) |
| `get_item` | Read stored document text or exact 1-based line windows (`lines: "120-180"`) |
| `get_outline` | Inspect section tree with line spans (`item_id`) or read a node's parent/children/siblings/text (`node_id`) |
| `get_asset` | Fetch embedded diagram/image bytes referenced by a hit (`images`) as an MCP image block |
| `get_entity` | Inspect an extracted entity with parent `item_id`, `chunk_id`, and `item_sensitive` state |
| `list_sources` | List connected sources, connector types, and last sync status |
| `get_source` | Inspect a single source (credentials redacted) |
| `memory_status` | Check server version, embedder readiness, and pending embedding count |

### Standard Client Config Snippets

**Local desktop (`stdio` — Claude Code / Cursor / Windsurf / Zed):**
```json
{
  "mcpServers": {
    "anchorcore": {
      "command": "/Applications/AnchorCore.app/Contents/MacOS/anchorcore",
      "args": ["mcp"],
      "env": {
        "ANCHOR_BACKEND_URL": "http://127.0.0.1:8000"
      }
    }
  }
}
```
*(Or click **Agents → Connect** inside the AnchorCore UI, or run `npx skills add Atsirkunov/anchorcore --skill anchorcore-setup`.)*

**Team Self-Hosted (Streamable HTTP `/mcp` — Claude Code):**
```bash
claude mcp add --transport http anchorcore https://memory.company.internal/mcp \
  --header "Authorization: Bearer ac_tok_YOUR_SCOPED_TOKEN"
```

---

## 2. Directory-by-Directory Submission Checklists

### 2.1 Official MCP Registry (`registry.modelcontextprotocol.io`)
- **Tool:** [`mcp-publisher`](https://github.com/modelcontextprotocol/registry)
- **Prerequisite for OCI verification:** Before publishing the container package, add this label to `hosting/Dockerfile` (e.g. alongside `v1.9.1`):
  ```dockerfile
  LABEL io.modelcontextprotocol.server.name="io.github.atsirkunov/anchorcore"
  ```
- **Draft `server.json` manifest** (validate with `mcp-publisher validate server.json` before `mcp-publisher publish`):
  ```json
  {
    "$schema": "https://static.modelcontextprotocol.io/schemas/2025-12-11/server.schema.json",
    "name": "io.github.atsirkunov/anchorcore",
    "title": "AnchorCore",
    "description": "Local-first SQLite+MCP search across folders, GitHub, Notion, Confluence, Slack, Drive, Jira, Linear, Miro, and JSON APIs with exact line citations and an upstream Sensitive gate.",
    "version": "1.9.0",
    "websiteUrl": "https://anchorcore.dev",
    "repository": {
      "url": "https://github.com/Atsirkunov/anchorcore",
      "source": "github"
    },
    "packages": [
      {
        "registryType": "oci",
        "registryBaseUrl": "https://ghcr.io",
        "identifier": "ghcr.io/atsirkunov/anchorcore:1.9.0",
        "version": "1.9.0",
        "transport": {
          "type": "streamable-http",
          "url": "http://127.0.0.1:8000/mcp"
        },
        "environmentVariables": [
          {
            "name": "ANCHOR_EDITION",
            "description": "Edition mode (team for container deployments)",
            "isRequired": false
          },
          {
            "name": "ANCHOR_AUTH_SECRET",
            "description": "32+ byte signing secret required when Team auth is enabled",
            "isRequired": true,
            "isSecret": true
          }
        ]
      }
    ]
  }
  ```
- **Steps:**
  1. [ ] Add `LABEL io.modelcontextprotocol.server.name="io.github.atsirkunov/anchorcore"` to `hosting/Dockerfile` (ship in `v1.9.1`).
  2. [ ] Install `mcp-publisher`, run `mcp-publisher login github` (ensure `.mcpregistry_*` is gitignored).
  3. [ ] Run `mcp-publisher validate server.json && mcp-publisher publish`.
  4. [ ] Verify: `curl "https://registry.modelcontextprotocol.io/v0/servers?search=anchorcore"`.

### 2.2 Glama.ai (`glama.ai/mcp/servers`)
- **Ownership manifest:** `glama.json` is already added at the repository root (`"maintainers": ["Atsirkunov"]`).
- **Steps:**
  1. [ ] Push `glama.json` to `main`.
  2. [ ] Visit `https://glama.ai/mcp/servers` → **Add Server** → submit `https://github.com/Atsirkunov/anchorcore`.
  3. [ ] Claim ownership via `glama.json` and paste the Medium Description + tags from §1.

### 2.3 Smithery (`smithery.ai`)
- **Steps:**
  1. [ ] Sign in with GitHub at `https://smithery.ai/` → **Publish / Add Server**.
  2. [ ] Link `https://github.com/Atsirkunov/anchorcore` (note: local binary / self-hosted Streamable HTTP `/mcp` server; paste §1 description, 12-tool table, and `claude mcp add --transport http` snippet).
  3. [ ] Link back to `https://anchorcore.dev/vs/multi-mcp` for benchmark methodology.

### 2.4 Cursor Directory (`cursor.directory`)
- **Steps:**
  1. [ ] Visit `https://cursor.directory/mcp` → **Submit MCP**.
  2. [ ] Name: `AnchorCore` · Category: `Search` / `Developer Tools` · URL: `https://anchorcore.dev` · Repo: `https://github.com/Atsirkunov/anchorcore`.
  3. [ ] Paste the local `stdio` JSON config and Medium Description from §1.

### 2.5 Community MCP Directories (`mcp.so`, `pulsemcp.com`, `mcpservers.org`)
- [ ] **`mcp.so`:** Submit `https://github.com/Atsirkunov/anchorcore` via Submit Server form with Short Tagline + tags.
- [ ] **`pulsemcp.com`:** Submit via `https://www.pulsemcp.com/servers` (highlight `v1.9.0` 10-connector + Streamable HTTP `/mcp` + live-binary benchmark).
- [ ] **`mcpservers.org`:** Submit `https://github.com/Atsirkunov/anchorcore` under Search / Knowledge Management.

### 2.6 Awesome Lists & Ecosystem Repos (Check License Rules Before Opening PRs)
- [ ] **`punkpeye/awesome-mcp-servers` & `appcypher/awesome-mcp-servers`:** Add one-liner under *Search* / *Knowledge & Memory*:
  ```markdown
  - [AnchorCore](https://github.com/Atsirkunov/anchorcore) - Local-first Rust + SQLite private AI search and 12-tool read-only MCP server across folders, GitHub, Notion, Confluence, Slack, Drive, Jira, Linear, Miro, and JSON APIs with exact line citations and an upstream Sensitive gate.
  ```
- [ ] **`rust-unofficial/awesome-rust`:** Check license eligibility (some lists require OSI-approved licenses; if source-available is excluded, skip instead of opening a rejected PR).
- [ ] **`awesome-selfhosted/awesome-selfhosted`:** Note that `awesome-selfhosted` strictly requires OSI-approved free software licenses — **do not submit there** while under source-available `LICENSE.md` (use `r/selfhosted` self-promotion guidelines with transparent source-available disclosure instead).
- [ ] **Obsidian Community / Forum Showcase:** Share `/guides/obsidian` + `/vs/qmd-and-grep` in Obsidian Forum *Share & Showcase* (emphasizing: vault stays untouched in place, plus PDFs/Office/diagrams/trackers alongside Markdown, free for personal use).

---

## 3. Two-Minute Recipe: Real Claude Code `/context` Before/After Screenshot

For Show HN, `r/ClaudeAI`, `r/cursor`, and X (Hook A in `docs/website-copy-and-gtm-proposal-2027-01-02.md`), capture a real side-by-side `/context` terminal screenshot so readers see the exact token delta in Claude Code itself:

1. **Before (Multi-MCP profile in a scratch directory):**
   - Temporarily enable 4–5 standard SaaS MCPs (e.g., Atlassian/Jira, Linear, Notion, Google Drive, GitHub) in a scratch `.mcp.json` (disable deferred tool search or note both eager and deferred `/context` breakdowns).
   - Start a fresh `claude` session in that scratch dir and run `/context`.
   - Screenshot the `MCP tools` token line.
2. **After (AnchorCore single MCP in the same scratch directory):**
   - Replace `.mcp.json` with only AnchorCore (`anchorcore mcp` pointing at `http://127.0.0.1:8000`).
   - Start a fresh `claude` session and run `/context`.
   - Screenshot the `MCP tools` token line (12 tools, ~2.4k tokens) and one live `anchorcore - search` call returning cited lines across silos.
3. **Crop & place:**
   - Put the two crops side-by-side (clean dark/light terminal, no secrets or private repo names visible).
   - Save to `website/public/context-compare.png` (optional embed on `/vs/multi-mcp` and launch posts).
