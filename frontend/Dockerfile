FROM node:24-alpine AS build
WORKDIR /app
COPY package*.json ./
RUN npm ci
COPY . .
RUN npm run build

# Stock nginx made unprivileged by hand, the way nginxinc/nginx-unprivileged builds itself: no
# `user` directive, the pid and every temporary path under /tmp, and the cache and config owned by
# UID 101, since a root-owned /var/run and /var/cache are what otherwise make dropping privileges
# impossible. Nothing here serves anything but static files, so there is no reason to run as root.
#
# TEMPORARY: pinned to 1.31.9 for the nginx2root fixes (CVE-2026-123007 and related), which
# nginxinc/nginx-unprivileged has not published yet (it stops at 1.31.7). Go back to
# `FROM nginxinc/nginx-unprivileged:1.31-alpine` and drop the RUN below once it ships >= 1.31.9.
FROM nginx:1.31.9-alpine
RUN sed -i '/^user /d' /etc/nginx/nginx.conf \
 && sed -i 's,\(/var\)\{0\,1\}/run/nginx.pid,/tmp/nginx.pid,' /etc/nginx/nginx.conf \
 && sed -i '/^http {/a \    proxy_temp_path /tmp/proxy_temp;\n    client_body_temp_path /tmp/client_temp;\n    fastcgi_temp_path /tmp/fastcgi_temp;\n    uwsgi_temp_path /tmp/uwsgi_temp;\n    scgi_temp_path /tmp/scgi_temp;\n' /etc/nginx/nginx.conf \
 && chown -R 101:0 /var/cache/nginx /etc/nginx \
 && chmod -R g+w /var/cache/nginx /etc/nginx
COPY --from=build /app/dist /usr/share/nginx/html
COPY nginx.conf /etc/nginx/conf.d/default.conf
COPY security-headers.conf /etc/nginx/janus-security-headers.conf
USER 101
EXPOSE 8080
HEALTHCHECK --interval=15s --timeout=3s --start-period=5s --retries=3 \
  CMD wget --quiet --spider http://127.0.0.1:8080/index.html || exit 1
