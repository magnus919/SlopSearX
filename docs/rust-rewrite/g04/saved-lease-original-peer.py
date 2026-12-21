"""Exercise the original scheduler against the private G04 Valkey fixture."""

import asyncio
import json
import sys
from pathlib import Path

from valkey.asyncio import Valkey


class Store:
    is_connected = True

    def __init__(self, client):
        self._client = client

    async def get(self, key):
        value = await self._client.get(key)
        return json.loads(value) if value is not None else None


async def run(socket, tenant, saved_id, action):
    from slopsearx.saved_models import definition_from_payload
    from slopsearx.saved_store import SavedSearchStore

    async with Valkey(unix_socket_path=socket, socket_timeout=2) as client:
        saved = SavedSearchStore(Store(client), tenant)
        seconds, micros = await client.time()
        now = seconds + micros / 1_000_000
        if action == "claim":
            claim = await saved.claim(saved_id, now=now)
            if claim is None:
                return {"claimed": False}
            assert (claim.tenant, claim.search_id) == (tenant, saved_id)
            return {"claimed": True, "revision": claim.revision}

        previous = definition_from_payload(json.load(sys.stdin))
        assert previous.search_id == saved_id and previous.tenant == tenant
        return {
            "renewed": await saved.renew(previous),
            "released": await saved.release(previous),
            "published": await saved.commit(
                previous,
                {
                    "run_id": "stale-original-would-have-published",
                    "slot": 0,
                    "finished_at": now,
                    "expires_at": now + previous.retention_seconds,
                },
                None,
                now=now,
                next_due=now + previous.interval_seconds,
                policy_fingerprint=previous.policy_fingerprint,
            ),
        }


if __name__ == "__main__":
    repository, socket, tenant, saved_id, action = sys.argv[1:]
    assert action in ("claim", "stale")
    sys.path.insert(0, repository)
    from slopsearx import saved_store

    assert Path(saved_store.__file__).resolve() == Path(repository) / "slopsearx/saved_store.py"
    print(json.dumps(asyncio.run(run(socket, tenant, saved_id, action))))
