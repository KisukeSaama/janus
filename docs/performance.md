# Performance and footprint

Janus was first written in Java with Spring Boot. The Rust service replaced it with the same HTTP contract (paths, JSON, status codes, problem documents, cookies and headers) on the same database, so a deployment moves from one to the other without a manual step. The Java code is in the Git history before the commit that removed it.

The reason for the rewrite. Janus runs on a small host that also runs GitLab, where memory is the resource that runs out, and the Java service held about a third of a gigabyte doing nothing.

Measured on that host, with each build limited to 2 CPUs and 1 GB, PostgreSQL and OpenBao alongside, a local mock as the upstream, and `wrk` on separate cores; each figure is a 60-second run after a 30-second warm-up:

| | Java (Spring Boot) | Rust |
|---|---|---|
| Start to `/actuator/health` UP | ~16 s (15–20) | 0.4–0.9 s |
| Resident memory, idle after start | ~325 MB | ~18 MB |
| Gateway, API key, 64 connections | ~1.3k req/s, p99 ~225 ms | ~12.3k req/s, p99 8.7 ms |
| Gateway, API key, 256 connections | ~1.9k req/s, p99 ~500 ms | ~10.2k req/s, p99 44 ms |
| Gateway, bearer token, 64 connections | ~2.4k req/s | ~11.7k req/s |
| Gateway, stored response, 64 connections | ~2.2–2.8k req/s | ~25.5k req/s |
| Resident memory under that load | 0.5–0.9 GB | 26–55 MB |

Read them as orders of magnitude, not as capacity. The host was not idle (GitLab ran throughout, at a load average around 10), the upstream answered instantly from the same machine, so the figures measure Janus's own cost per call and nothing a real API adds, and each case ran once or twice. A real deployment is bounded long before this by its upstreams' rate limits, which Janus enforces. What carries over is the shape: the binary starts in under a second, so a restart is not an outage, and idles at a size that leaves the host's memory to GitLab.
