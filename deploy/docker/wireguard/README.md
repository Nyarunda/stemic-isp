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
5. Per router: on its Routers page in Stemic register the router's public key (it gives the router its tunnel
   address, 100.96.x.x). Add it here as a `[Peer]` with `AllowedIPs = <that address>/32`, then
   `wg syncconf wg0 <(wg-quick strip wg0)`. Stemic does not change this server for you; adding peers is by hand.
6. The router's own side (its WireGuard interface pointing at this server's public address and key) is the
   "Prepare" and "Connect" scripts under Routers, Scripts. Paste them yourself.

Then start RADIUS (see ../README.md, "RADIUS").
