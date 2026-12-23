# Isolated native HTTP staging with Compose

Use a disposable Linux Docker host with Compose v2 and preloaded, qualified
server and Valkey images. Set `SSX_STAGING_SERVER_IMAGE` and
`SSX_STAGING_VALKEY_IMAGE` to their local references and verify the resolved
image IDs against the qualification receipt. The Compose project uses an
internal network, publishes no host ports, and stores Valkey data in its own
named volume.

Run from the repository root using a unique project name for each rehearsal.

```bash
staging=(docker compose --project-name ssx-staging-rehearsal \
  --env-file /dev/null -f compose.native-staging.yml)
"${staging[@]}" config --quiet
"${staging[@]}" up --detach --no-build --wait --wait-timeout 90
"${staging[@]}" exec -T valkey wget -q -O- http://server:8080/healthz
"${staging[@]}" exec -T valkey wget -q -O- http://server:8080/openapi.json
"${staging[@]}" logs --no-color server valkey
"${staging[@]}" down
```

The ordinary `down` command preserves the project volume. The hosted CI
qualification uses a fresh project, checks that a synthetic Valkey value
survives service recreation, and removes its disposable project resources,
including its volume, when it exits.

## Explicit adapter selection

The packaged HTTP server, MCP server, and research worker use the same native
factories for ClinicalTrials.gov, Europe PMC, PubMed, PubChem, UniProt, EDGAR,
FRED, openFDA, Oyez, Open Library, MusicBrainz, TMDB, Nominatim, and Internet
Archive. For HTTP, pass one `--engine` argument per selected engine. For MCP
and worker, set `MCP_NATIVE_ENGINES` to a comma-separated list. An explicit
list replaces the command's normal startup selection.

Enable Europe PMC with `ENGINE_EUROPEPMC_ENABLED=true` and Internet Archive
with `ENGINE_INTERNETARCHIVE_ENABLED=true` before selecting either. Explicit
selection of a disabled adapter fails at startup. For FRED and TMDB, add
an engine entry before passing a credential through the corresponding
`ENGINE_FRED_API_KEY` or `ENGINE_TMDB_API_KEY` environment variable.

```yaml
engines:
  fred: {}
  tmdb: {}
```

These entries allow environment overrides while keeping the adapters' built-in
endpoints. Missing credentials make those providers unavailable for automatic
selection and their adapters refuse outbound requests without keys.

Brave, Reddit, Stack Exchange, Hacker News, and Hugging Face are also available
through explicit selection on all three processes. HTTP keeps its existing
default engine set and MCP and worker default to Wikipedia. Brave requires
`ENGINE_BRAVE_API_KEY`. Native Brave routes explicit News, Images, and Videos
to their dedicated endpoints by default. News results retain the `news` category.
Set `FEATURE_BRAVE_CATEGORY_ROUTING=0` to route those requests through Web.
Reddit uses an approved bearer token from `ENGINE_REDDIT_API_KEY`, or its
existing anonymous search path when no token is configured. Stack Exchange accepts
`ENGINE_STACKEXCHANGE_API_KEY`. Hugging Face accepts
`ENGINE_HUGGINGFACE_API_KEY` or the existing `HF_TOKEN` alias. Hacker News
does not use a credential. The packaged configuration does not support
Reddit's legacy `access_token` YAML field or Brave's adapter-internal
`_feature_brave_category_routing` field.

A search selecting a credentialed Brave, GitHub, Reddit, Stack Exchange, or
Hugging Face adapter goes to the provider on each request. These searches bypass
shared response caching and concurrent search reuse. Anonymous GitHub searches
use a new cache generation on upgrade so they cannot read entries captured
under pre-upgrade GitHub credentials. Removing or rotating a token therefore
does not serve a prior credentialed response from cache. The configured
provider credentials stay out of discovery, provider URLs where header
authentication applies, and returned search results.

Ashby, Greenhouse, Lever, arXiv, and Semantic Scholar are available through
the same explicit selection. The three job boards need a company in the
query, such as `engineer at example`. Job board requests use public endpoints
and require no credentials. Semantic Scholar supports its anonymous path
and the existing `ENGINE_SEMANTICSCHOLAR_API_KEY` setting. Configured keys
authenticate by header and bypass shared response caching and concurrent
search reuse. The existing search grants govern selection. HTTP keeps its
eight default engines. MCP and worker default to Wikipedia.

arXiv requires the executable private `ssx-atom-parser` beside the selected
native binary. All three native images and the release archive install it.
A missing or non-executable helper prevents startup when arXiv is selected.
The runtime joins parser work during shutdown. The hosted image checks
record the installed helper digest. Foundation records its digest and
exercises actual Atom parsing through the packaged HTTP server and research
worker. The installed authenticated MCP fixture exercises a company-scoped
Greenhouse lookup.

Packaged adapter tests require OS-enforced loopback networking. Linux fixtures
use an isolated namespace with no non-loopback interfaces or effective
capabilities. Local macOS executions require an inherited Seatbelt profile
that permits loopback TCP and the owned Valkey socket only. The fixtures check
that kernel egress is denied and that each YAML target matches its owned local
listener before starting the packaged process.

The first December 17, 2026 validation sent the synthetic query
`installed-package` to public Open Library without credentials. The fixture
had set only an environment override for an engine without a YAML settings
entry, so configuration fell back to the default endpoint. The corrected
fixture supplied the explicit YAML entry, and the isolated retry passed over
loopback. The launch preflight now refuses missing or overridden targets.

## Search suggestions

Suggestions are off by default. Set `enable_suggestions: true` in the
SlopSearX configuration and provide `ENGINE_BRAVE_API_KEY` to enable suggestions
in the native search runtime. For containers, mount the configuration and pass
the key to the server's environment. Search sends eligible queries to Brave
Suggest and uses DuckDuckGo autocomplete when Brave returns no usable
suggestions. SlopSearX caches suggestion results in Valkey and includes them in
JSON search responses. The public portal displays them as scoped search links
when the original search returns no results.

## Durable research worker

Preload the qualified native worker image and set `SSX_STAGING_WORKER_IMAGE`
to its local reference. Set `SSX_STAGING_RESEARCH_TENANTS` to a comma-separated
allowlist of disposable research tenants. The worker uses the same Valkey
service and internal network as HTTP.

```bash
staging_worker=( "${staging[@]}" -f compose.native-worker.yml )
"${staging_worker[@]}" config --quiet
"${staging_worker[@]}" up --detach --no-build --wait --wait-timeout 90
"${staging_worker[@]}" logs --no-color worker
"${staging_worker[@]}" down
```

The process emits `{"mode":"durable-research-worker","ready":true}` when it
has connected to Valkey and started its research pool. Hosted worker-image CI
starts only the worker and Valkey to qualify the worker's readiness and exit
status, then removes the disposable project and its volume.

## Native MCP resource server

Preload the qualified MCP image and set `SSX_STAGING_MCP_IMAGE` to its local
reference. Set `SSX_STAGING_MCP_AUTHORITY` to the disposable OAuth authority
namespace, `SSX_STAGING_MCP_TENANTS` to its comma-separated tenant allowlist,
and `SSX_STAGING_MCP_ISSUER_URL` to the authority's root issuer URL. The hosted
fixture uses `http://127.0.0.1:8000/` inside the container.

```bash
staging_mcp=( "${staging[@]}" -f compose.native-mcp.yml )
"${staging_mcp[@]}" config --quiet
"${staging_mcp[@]}" up --detach --no-build --wait --wait-timeout 90
"${staging_mcp[@]}" logs --no-color mcp
"${staging_mcp[@]}" down
```

The service listens on loopback inside its container and uses the private
Valkey service. Hosted MCP image CI exercises OAuth resource metadata and
anonymous denial from within the container, then verifies graceful shutdown
and removes its disposable project and volume. Deployment through a reverse
proxy requires its own TLS, session affinity, and reconnect qualification.

## Combined native staging

On a disposable Linux host, preload the qualified server, worker, MCP, and
Valkey images for the same architecture and set all image and fixture
variables above. Use the image IDs recorded by the component qualification
runs. Pass a fresh evidence directory under the disposable host's temporary
root.

```bash
bash scripts/check-native-staging-topology.sh "$RUNNER_TEMP/native-topology-evidence"
```

The smoke runs all four services in one private Compose project with one
Valkey instance. It checks peer HTTP readiness and the native API contract,
worker readiness, anonymous MCP denial, and clean shutdown of all three
native processes. Verify the recorded image IDs against their qualification
receipts. The smoke removes the project and its disposable volume.

For hosted staging, dispatch the server, worker, and MCP image qualification
workflows for the same source revision with `export_staging_image` enabled.
Wait for all three to succeed and note their numeric run IDs. Then dispatch
**O04 combined native Compose staging** for that revision with the three IDs.
The combined workflow runs on Linux amd64 and arm64 and rejects component
runs from another revision. It verifies each transferred archive and loaded
image ID before starting Compose. It uses the Valkey digest recorded by the
MCP qualification job for that architecture.

Exported image bundles are available for two days. Use the
`o04-native-topology-<architecture>-<revision>` evidence artifact to review
the combined smoke and the component run IDs it consumed.

## Native public portal

The packaged `ssx-server` serves the public portal at `GET /` and HTML results
at `GET /search?q=...`. The portal and API use the same configured engines,
search policy, and Valkey-backed search service. Scoped JSON and YAML links
keep the search parameters when opening a machine-readable view.

The initial theme defaults to dark. Set `SLOPSEARX_PORTAL_DEFAULT_THEME=darker`
in the server process environment for a darker initial page. Follow the
[portal deployment runbook](../../PORTAL_DEPLOYMENT.md) for browser and proxy
checks.

## Protected packaged runtime evidence

The Linux x86-64 and ARM64 Foundation runtime jobs run
`cargo xtask check O04 --output target/rust-evidence/O04.json` after their
existing packaged-process and workflow checks. The gate reads the receipts
and executables from that job's clean checkout and pinned toolchain. It binds
HTTP and private TLS Jev completion to the actual server, test harness, Valkey,
and parser bytes. It checks the installed MCP and worker launch paths and
hashes, exact W03 case completion, and W09's native workflow catalog and T01
evidence binding. Each protected Foundation job requires the O04 receipt for
its own runtime partition. The same-job verifier reads the read-only copies
captured before HTTP and Jev execution. Each process check compares the actual
launch files with the saved bytes before and after execution. The workflow
retires the copies after verification, including on a failed step. It runs the
joined check immediately after the installed MCP and worker evidence, without
starting another service or repeating package builds.

The server, MCP, and worker image jobs also read the live Linux process
inventory and the service's PID 1 executable and mapped filenames in their
existing isolated startup checks. The audit runs under the image's non-root
UID and matches the live executable digest against that image's installed
binary manifest. This complements each image's exported filesystem scan.
The process audit covers those ready containers at the time of the check.

See the [native release archive qualification](NATIVE_RELEASE_ARCHIVES.md)
for installation and version evidence. Actual cross-version archive upgrade
and rollback remain pending. Compose and Kubernetes staging, signed archive
attestation, immutable promotion, and production rollout have their own
procedures and evidence.
