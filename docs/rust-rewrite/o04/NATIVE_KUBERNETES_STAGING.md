# Native HTTP staging on Kubernetes

Use the standalone `k8s/native-http-staging` manifests in a disposable
namespace. Load the qualified `ssx-server:qualification` image on the cluster
nodes and check its image ID against the component qualification receipt. The
namespace needs a disposable Valkey instance and a
`slopsearx-native-staging-valkey` Secret with a `url` key. The deployment reads
that value at startup.

The HTTP listener is available through the namespace's ClusterIP Service.
Startup and readiness use the native `/healthz` endpoint. It reports local
HTTP readiness. Establish whether the shared store and search path are usable
with a separate Service-level probe against a deterministic upstream fixture.
Liveness checks the HTTP socket. The initial CPU and memory settings match the
existing deployment's budgets and need measurement during staging.

Before applying, render and server-side dry-run the staging manifests against
the selected disposable namespace. Record the workload conditions,
EndpointSlice membership, a Service-level HTTP probe, and graceful Pod
termination. This slice covers the native HTTP workload and Service. The
combined HTTP, worker, and MCP deployment, ingress, and transport affinity
have separate qualification requirements.

On a disposable Linux CI runner with Docker, kind, and kubectl, preload the
server image and set `SSX_NATIVE_KUBE_VALKEY_IMAGE` to the qualified local
Valkey fixture reference. Run the smoke with a fresh evidence directory:

```bash
bash scripts/check-native-kubernetes-http.sh "$RUNNER_TEMP/native-kube-http-evidence"
```

The smoke creates a new kind cluster and kubeconfig, checks server-side dry
run and rollout, verifies a ready EndpointSlice, and probes the HTTP API from
a Pod on the cluster network. It removes the cluster when it exits.

For the hosted Linux amd64 rehearsal, run **O04 packaged native server
image** with `export_staging_image` enabled for the revision being rehearsed.
Once it succeeds, pass its run ID to **O04 native HTTP Kubernetes staging**
for that same revision. The Kubernetes workflow checks the component
archive and loaded image ID, uses the Valkey digest from the server's Compose
receipt, and retains the result as a short-lived CI artifact.

## Durable research worker

Use `k8s/native-worker-staging` in the same disposable namespace. Load the
qualified `ssx-worker:qualification` image with loopback readiness support.
The worker reads the namespace's Valkey Secret and grants research to the
disposable `worker-owner` tenant.

The startup and readiness probes execute the packaged worker probe inside the
Pod. The listener opens after Valkey setup and research-pool startup, and closes
when shutdown begins. Probe success observes that process lifecycle. There is
no Service for the worker.

The deployment starts one replica and replaces it before starting a new
revision. It allows 30 seconds for shutdown. The CPU and memory values are
initial staging budgets. Check the server-side dry-run, rollout, probe result,
and joined shutdown against disposable Valkey before relying on this manifest.

For a hosted rehearsal with the worker enabled, also export the native worker
image for the same revision and pass its run ID as `worker_run`. The workflow
checks both archives and imports both qualified images. After HTTP verification
it deploys the worker, checks the native probe, signals that disposable worker,
and verifies exit code zero and readiness after one restart.

## Native MCP resource server

Use `k8s/native-mcp-staging` in the same disposable namespace. Load the
qualified `ssx-mcp:qualification` image and reuse the namespace's Valkey
Secret. The deployment uses the `qualification` OAuth authority and tenant.
It listens on Pod loopback and uses a loopback root issuer for the fixture.

Readiness checks for the anonymous MCP authorization response from inside
the Pod. This confirms the resource server is accepting requests. Exercise
OAuth discovery, an authenticated MCP call, and joined shutdown separately
when qualifying the packaged service. The initial workload budgets match
the HTTP and worker fixtures and need measurement during staging.

The manifest deploys one replica and replaces it before starting a new
revision. It has no Service. A public issuer, reverse proxy, and
multi-replica session routing require separate integration and qualification.

For the hosted rehearsal, export the native MCP image for the same revision
and pass its run ID as `mcp_run`. The fixture checks the anonymous challenge
and OAuth resource metadata inside the Pod, then signals the MCP process and
verifies exit code zero and readiness after one restart. The same namespace
can exercise HTTP, the worker, and the MCP resource server.

## Session ownership across replicas

The packaged MCP fixture exercises two native processes sharing one disposable
Valkey and OAuth authority. A session initialized on one process is rejected
by the other, including after the issuing process stops. A client can
initialize a fresh session on the surviving process for either stateful
Streamable HTTP or legacy SSE.

Before exposing these stateful modes in staging, exercise the deployed proxy
with this sequence. Keep requests for an active session on the issuing
replica, including legacy SSE GET and its advertised POST URL. After shutting
down that replica, verify the client detects the loss and initializes on a
ready replica. Run the proxy check alongside the component fixture to verify
affinity and recovery through the deployed route.

The packaged Linux CI rehearsal runs HAProxy and two installed native MCP
processes against disposable Valkey in a private network namespace. Two
loopback source addresses exercise both healthy replicas. The stateful
Streamable HTTP client initializes, opens its GET event stream, and completes
a `tools/list` POST with an SSE result on the issuing replica. The legacy client opens SSE and
uses its advertised POST URL to initialize and list tools on that same
replica. After the issuing replica shuts down, both streams end. The surviving
route rejects both stale session identifiers and accepts fresh sessions.
Both clients repeat the successful exchange after reconnecting.

### G05 operator handoff

For [#943](https://github.com/magnus919/SlopSearX/issues/943), record the
ingress affinity key, its lifetime, the readiness signal, and how the proxy
drains streams during replacement. Stateful Streamable HTTP GET, POST, and
DELETE requests with a session ID must reach the issuing process. Legacy SSE
GET and subsequent requests to its advertised POST URL must reach the same
process. The rehearsal uses source IP. Use that policy only where all requests
in a session keep the same address through the proxy.

On stream loss or an unknown session, initialize a fresh Streamable HTTP
session or open a fresh legacy SSE stream and use its new POST URL. Valkey
retains shared durable records, claims, and quotas. Live streams and session
identifiers belong to a single process. Check the outcome of an interrupted
write before repeating it.

### G07 rollout check

For [#945](https://github.com/magnus919/SlopSearX/issues/945), stage the exact
candidate image through the intended ingress. Confirm both replicas are ready,
then exercise both transports and retire the issuing replica. Require both
old identifiers to be rejected on the surviving route and require both fresh
sessions to complete a tool exchange. Record the artifact digest, routing and
drain settings, replica and client observations, and recovery result in the
rollout evidence. A failed affinity or reconnect check blocks traffic
promotion. Production rollout still requires its separate authorization.
