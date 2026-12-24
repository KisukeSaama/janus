# Deployment

Two independent paths: the GitLab pipeline this repository uses, which deploys behind Traefik, and a standalone Compose file with its own nginx. Every setting is in [configuration.md](configuration.md).

## GitLab CI/CD (Traefik)

GitLab runs the backend and frontend test suites and a dependency scan, then builds one image, `janus`, in its registry: the binary with the console inside it. It is scanned before it is pushed. A push to `develop` builds the `develop` images and exposes a manual DEV deployment; a `v*` tag builds immutable release images and automatically deploys PROD. Traefik is the only public reverse proxy and terminates HTTPS.

- DEV: `https://janus-d.kisukesaama.com`
- PROD: `https://janus.kisukesaama.com`
- Manual DEV deployment/shutdown: `deploy_dev`, `stop_dev`
- Manual PROD shutdown: `stop_prod` (available only in a release-tag pipeline)

Configure these GitLab CI/CD variables (names only; never commit their values):

- `JANUS_POSTGRES_PASSWORD`
- `JANUS_ADMIN_PASSWORD` (at least 8 characters with an upper-case letter, a lower-case letter and a digit: the deployment job rejects anything shorter or simpler before it reaches the server; the production profile also refuses, at startup, a placeholder or a password equal to the username)
- `JANUS_OPENBAO_TOKEN`
- `JANUS_OPENBAO_SEAL_KEY` (environment-scoped; 32 random bytes in base64, from `openssl rand -base64 32`)
- `JANUS_ADMIN_EMAIL` (optional, defaults to `admin@localhost`; set it, or the first account's expiry notices go nowhere)
- `JANUS_PRIVATE_DESTINATIONS_ENABLED` (optional, defaults to `false`; not a secret, so leave it unmasked and scope it to the one environment that needs it)

Use environment-scoped values for `dev` and `production`, protect the production values, and protect the `v*` tag pattern so those values are available to release pipelines. The runner must have the `devops` tag and Docker socket access; the server must already provide the external `traefik` network. Deployment files live in `/home/kisuke/deploy-janus/{dev,prod}` and persistent data in `/home/kisuke/janus/{dev,prod}`. Because the runner exposes the host Docker socket but does not mount `/home/kisuke`, the pipeline stages those files onto the host through a short-lived container. Secret files are written under a `077` umask, then land on the host as `600` inside a root-owned `700` directory, owned by uid 10001, which the image runs as. Compose uses file bind mounts for these secrets and the daemon resolves them as root, so the directory bounds other host users and the file's own owner and mode decide which container can read it. The OpenBao seal key is the exception, `644`, because the vault reads it as a user its image chooses.

DEV and PROD both keep OpenBao file storage persistent and need no manual step: `deploy/openbao/bootstrap.sh` runs as part of every deployment and reconciles the vault with the environment-scoped variables. On a first pipeline it initializes OpenBao, enables the `secret` KV v2 mount, writes the `janus` policy, and creates the application token with the id held in `JANUS_OPENBAO_TOKEN`. On later runs it verifies and renews. The policy it writes is:

   ```hcl
   path "secret/data/janus/*" {
     capabilities = ["create", "read", "update"]
   }
   path "secret/metadata/janus/*" {
     capabilities = ["read", "delete"]
   }
   ```

File storage starts sealed on every restart, and a sealed OpenBao answers 503 to everything while its health check still passes — a deployment that looks green until the first credential write fails. Both environments therefore auto-unseal through OpenBao's `static` seal, using their own environment-scoped `JANUS_OPENBAO_SEAL_KEY`. That key decrypts the vault and lives on the same host as the data it opens, so anyone with the server has both; it is a CI variable so a stolen data directory is useless on its own and a rebuilt server can be handed it again. Treat it like the storage itself: losing it means losing every stored secret. `bao operator rekey` is not enough to recover from that — only the recovery share written to `${DATA_DIR}/{dev,prod}/openbao-bootstrap/init.json` is, alongside the root token, which is why those directories are `700` and worth backing up.

Rotating the seal key means setting `previous_key` alongside `current_key` in `deploy/openbao/openbao.hcl`, deploying once so the storage is re-encrypted, then dropping the old pair. A vault that was already initialized under the default Shamir seal before this change will refuse to start against a `static` seal; migrating it needs `bao operator unseal -migrate`, and an OpenBao that has never held a secret is faster to wipe and let the pipeline rebuild.

Static seal auto-unseal requires OpenBao 2.4.0 or newer; the images are pinned to 2.6.

Create a production release with:

```bash
git tag v1.2.3
git push origin v1.2.3
```

## Standalone, with nginx (`compose.prod.yml`)

`compose.prod.yml` is a second, independent path for deployments without Traefik: nginx terminates TLS itself from `deploy/certs/tls.crt` and `deploy/certs/tls.key`, and images are built locally rather than pulled. That nginx runs as an unprivileged user, listening on 8080 and 8443 with Compose publishing 80 and 443 in front of them, so **the key must be readable by uid 101** — `chown 101 deploy/certs/tls.key && chmod 640 deploy/certs/tls.key`. A key only root can read makes the container exit at startup with a permission error naming the file. Secrets are read from `./.secrets/{postgres_password,openbao_token,admin_password,openbao_seal_key}` (the seal key is 32 random bytes in base64, `openssl rand -base64 32`, as in the pipeline), and `JANUS_PUBLIC_HOST` must name the public host. The certificate, its key and these secret files must all be provided before it will start; none of them is in source control. After the first `up`, initialise OpenBao once with `docker compose -f compose.prod.yml --profile bootstrap run --rm openbao-init`. The GitLab pipeline does not use this file.

## Known limitations

This milestone intentionally remains a modular monolith. Before broad production use, add organization-specific identity (OIDC/SAML) for administrators, OpenBao AppRole or workload identity with automatic token renewal, and structured log export with SIEM retention.

Eight mechanisms are deliberately per-instance and must move to a shared store before running more than one replica: the verified-key cache, the administrator password cache, the authorisation cache, the authentication throttle, the response store, the policy rate-limit buckets, the per-client rate-limit buckets, and the register of open console sessions that a password change ends.

The property that makes them safe on one instance is that every administrative change drops what it invalidated as part of the same request: rotating a secret, withdrawing a grant, disabling an API or purging the cache all take effect on the next call rather than at the end of a timeout. **That guarantee is what a second replica breaks.** An administrative call is received by one instance and invalidates only that one; the others go on serving what they hold until their own entry expires — within ten seconds for an authorisation, five seconds for an API slug that named nothing (so an API created on one instance is unknown to the others for that long), five minutes for a verified key, and for as long as its freshness lasts for a stored response. Revocation is the operation that suffers: an API key rotated, or a service disabled, on instance A is still accepted by instance B for up to five minutes, because a verified key is answered from memory without reading the service again. Add a shared store, or a bus these caches listen on, before running more than one.

Two more consequences of the same shape. A response store warms per replica, which costs latency and nothing else. A rate limit, on the other hand, is effectively multiplied by the number of replicas: divide the configured allowances accordingly, or move the buckets to Redis, before scaling out.

Also still open: outbound DNS/IP pinning appropriate to your network, and integration tests against a real OpenBao (the database tests use a disposable PostgreSQL; OpenBao is stood in for).
