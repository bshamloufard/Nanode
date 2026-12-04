# 0005 Capsule parts are content-addressed

Date: 2026-12-03. Status: provisional.

The capsule is written at the end of every turn. Most turns change little:
the session log grows, a patch changes, the repository bundle often does
not. Parts are stored under their SHA-256, the daemon asks which the store
lacks, and uploads only those. The manifest is the capsule; the two newest
manifests are kept and unreferenced blobs are swept.

The daemon uploads straight to object storage with short-lived signed URLs
from the control plane, so capsule bytes do not pass through the control
plane and the sandbox holds no storage credential.
