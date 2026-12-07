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
