"""Legacy multi-tenant token-bucket rate limiter and config parser.

WARNING: Legacy prototype with known edge-case bugs:
- Negative clock skew drains tokens below zero.
- Large timestamp jumps can overflow fixed-width integer arithmetic.
- Malformed config entries raise uncaught ValueError / IndexError or silently overwrite.
- Zero capacity / zero rate / zero cost inputs are not validated cleanly.
"""

class LegacyRateLimiter:
    def __init__(self):
        self.tenants = {}

    def load_config_line(self, line: str):
        # Expected: "tenant=acme;cap=100;rate=10;burst=20"
        parts = {}
        for item in line.strip().split(";"):
            k, v = item.split("=")
            parts[k.strip()] = v.strip()
        tenant = parts["tenant"]
        cap = int(parts["cap"])
        rate = int(parts["rate"])
        burst = int(parts.get("burst", cap))
        self.tenants[tenant] = {
            "cap": cap,
            "rate": rate,
            "burst": burst,
            "tokens": cap,
            "last_ms": 0,
        }

    def allow(self, tenant: str, now_ms: int, cost: int) -> bool:
        state = self.tenants[tenant]
        elapsed_ms = now_ms - state["last_ms"]
        # Buggy: negative elapsed_ms reduces tokens; unchecked multiplication can overflow
        added = (elapsed_ms * state["rate"]) // 1000
        state["tokens"] = min(state["cap"], state["tokens"] + added)
        state["last_ms"] = now_ms
        if state["tokens"] >= cost:
            state["tokens"] -= cost
            return True
        return False
