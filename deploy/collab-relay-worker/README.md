# Kiln Collab Relay Worker (Cloudflare Workers + Durable Objects)

Zero-dependency HTTPS room-code relay for `kiln collab` over the internet — **no port-forwarding required**.

## Security Model

- One Durable Object instance per room (`idFromName(roomCode)`), with in-memory Promise wakeups (zero polling overhead).
- `Authorization: Bearer <ticket>` passes end-to-end opaquely from peers to your local `kiln collab` host; the relay never inspects, stores, or logs session tickets.
- Hosts authenticate control calls (`pull`, `respond`, `unregister`) using a per-room 256-bit `X-Kiln-Relay-Host-Token` verified in constant time.

## 30-Second Deploy

```bash
cd deploy/collab-relay-worker
npx wrangler deploy
```

Wrangler outputs your worker URL, e.g. `https://kiln-collab-relay.<subdomain>.workers.dev`.

Verify health:

```bash
curl https://kiln-collab-relay.<subdomain>.workers.dev/relay/v1/health
# {"ok":true,"rooms":0}
```

## Using with `kiln collab`

**Host (Alex):**

```bash
kiln collab host \
  --project ./my-game \
  --room KILN-42 \
  --relay https://kiln-collab-relay.<subdomain>.workers.dev
```

Share the room code (`KILN-42`), relay URL, and generated ticket file out-of-band with your teammate.

**Peer (Sam):**

```bash
kiln collab join \
  --project ./my-game-mirror \
  --room KILN-42 \
  --relay https://kiln-collab-relay.<subdomain>.workers.dev \
  --ticket-file ./room.ticket \
  --actor sam-agent
```
