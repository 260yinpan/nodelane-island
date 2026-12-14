# island.nodelane.net

专用 Debian 12 主机，公网只需 Web 的 TCP 80/443 和受控的 SSH 管理入口。安装 `docker.io docker-compose caddy`，将本目录的 `compose.yml` 和 `Caddyfile` 放在 `/opt/island/`。保持目录名不变，Compose 据此命名数据卷。

```sh
cd /opt/island
install -d -m 755 /srv/island/{website,store,releases,updates}
if [ ! -f .env ]; then
  (umask 077; echo ADMIN_API_KEY=$(openssl rand -hex 32) >.env
   echo POSTGRES_PASSWORD=$(openssl rand -hex 32) >>.env)
fi
docker-compose -f compose.yml up -d
curl -f http://127.0.0.1:5000/health/ready
caddy validate --adapter caddyfile --config Caddyfile
install -m 644 Caddyfile /etc/caddy/Caddyfile
systemctl reload caddy
```

- **官网**：将仓库 `website/` 内容同步到 `/srv/island/website/`。Caddy 自动获取和续期证书。
- **应用**：首次上线时在 `/srv/island/updates/latest.json` 放入 `{"schema":1,"channel":"stable","latest":null}`。将已验收的安装程序和摘要上传到 `/srv/island/releases/<版本>/`，公网回读核对，再将[签名清单](../docs/design/updates-and-store.md#应用升级)上传到同盘的非公开临时路径，`mv` 替换 `latest.json`。保存上一版清单供撤回，已发布的文件名和内容不可复用。
- **插件**：通过 SSH 本地转发 `-L 5000:127.0.0.1:5000` 访问 `http://127.0.0.1:5000/manage`。用 `.env` 中的管理密钥创建作者和仅含 `package:push` 的发布密钥。按[发布契约](../docs/design/plugin-publishing.md)先将截图放在 `/srv/island/store/<id>/<版本>/`，再签名、上传到 `https://island.nodelane.net/v3/index.json`。签名私钥只存放在发布机。
- **备份**：先对 `postgres` 服务执行 `pg_dump -U nushelf -Fc nushelf`，再备份 `packages` 卷和 `/srv/island`，单独加密保管 `.env`。还原时先停 `registry`，恢复包和数据库后再启动，核对 `/health/ready` 和公网搜索。详细步骤见 [NuShelf](https://github.com/MCKanpolat/NuShelf/blob/v0.2.0/docs/deployment.md#backup-and-restore)。
