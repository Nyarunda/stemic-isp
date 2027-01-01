# Tunnel between the server and your routers (you run this; nothing here runs by itself)

Routers reach the server over WireGuard. FreeRADIUS listens only on the tunnel address (100.96.0.1), so the
internet cannot reach it. The server's private key lives on the host only, never in git or a container.

1. Install on the server host: `apt install wireguard`.
2. Make the key and config:
   ```
   umask 077
   wg genkey | tee /etc/wireguard/server.key | wg pubkey > /etc/wireguard/server.pub
   cp /opt/stemic/deploy/docker/wireguard/wg0.conf.example /etc/wireguard/wg0.conf
   nano /etc/wireguard/wg0.conf     # paste the key from /etc/wireguard/server.key into PrivateKey
   ```
3. Open UDP 51820 in the server's firewall (only this port; 1812/1813 are NOT opened publicly).
4. `systemctl enable --now wg-quick@wg0`, then `ip addr show wg0` should show 100.96.0.1.
5. Routers are added automatically. Register a router's key on its Routers page in Stemic; within a minute
   this server adds the peer by itself, and removes it when the router is retired. Install the small helper once:
   ```
   cp /opt/stemic/deploy/docker/wireguard/sync-peers.sh /usr/local/sbin/stemic-wg-sync
   chmod 0755 /usr/local/sbin/stemic-wg-sync
   cp /opt/stemic/deploy/docker/wireguard/stemic-wg-sync.{service,timer} /etc/systemd/system/
   systemctl daemon-reload && systemctl enable --now stemic-wg-sync.timer
   ```
   It only reads the router list, accepts only a /32 inside 100.96.0.0/16 (never .0.0, .0.1 or .255.255), never
   removes peers if the list cannot be read, and logs to the system journal (`journalctl -t stemic-wg-sync`).
   It does not touch any router.
6. The router's own side (its WireGuard interface pointing at this server's public address and key) is the
   "Prepare" and "Connect" scripts under Routers, Scripts. Paste them yourself.

Then start RADIUS (see ../README.md, "RADIUS").
