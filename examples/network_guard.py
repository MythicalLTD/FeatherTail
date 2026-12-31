#!/usr/bin/env python3
"""FeatherTail Network Guard client. Python 3.10+, standard library only."""
import argparse
import json
import os
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None  # Never forward an administrator token to another URL.


class NetworkGuard:
    def __init__(self, base_url, token):
        url = urllib.parse.urlsplit(base_url)
        local = url.hostname in ("localhost", "127.0.0.1", "::1")
        if not url.hostname or not (url.scheme == "https" or (local and url.scheme == "http")):
            raise ValueError("Use HTTPS or a loopback HTTP address")
        if url.query or url.fragment or url.username or not token.strip():
            raise ValueError("Check the node URL and token")
        self.endpoint = base_url.rstrip("/") + "/api/v1/admin/network-guard"
        self.token = token
        self.http = urllib.request.build_opener(NoRedirect)

    def _request(self, method, suffix="", policy=None, revision=None):
        data = None if policy is None else json.dumps(policy).encode()
        request = urllib.request.Request(
            self.endpoint + suffix, method=method, data=data,
            headers={"Authorization": "Bearer " + self.token, "Content-Type": "application/json"},
        )
        if revision is not None:
            request.add_header("If-Match", json.dumps(revision))
        try:
            with self.http.open(request, timeout=15) as response:
                return json.load(response)
        except urllib.error.HTTPError as exc:
            detail = exc.read(2048).decode(errors="replace")
            raise RuntimeError(f"HTTP {exc.code} {detail}") from exc

    def status(self):
        return self._request("GET")

    def preview(self, policy):
        return self._request("POST", "/preview", policy)

    def apply(self, policy, revision=None):
        plan = self.preview(policy)
        if plan["blocked_reason"]:
            raise RuntimeError(plan["blocked_reason"])
        if revision is not None and revision != plan["revision"]:
            raise RuntimeError("The policy has changed. Review the current revision.")
        if revision is None and policy.get("mode") in ("trial", "enforce"):
            raise ValueError("Pass the reviewed revision for trial or enforcement")
        return self._request("PUT", policy=policy, revision=plan["revision"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("policy", nargs="?", type=Path, help="JSON file to preview")
    parser.add_argument("--apply", action="store_true", help="Replace the full node policy")
    parser.add_argument("--revision", help="Reviewed revision returned by the node")
    args = parser.parse_args()
    client = NetworkGuard(os.environ["FT_URL"], os.environ["FT_TOKEN"])
    if args.policy:
        policy = json.loads(args.policy.read_text())
        result = client.apply(policy, args.revision) if args.apply else client.preview(policy)
    elif args.apply:
        parser.error("--apply requires a policy file")
    else:
        result = client.status()
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    try:
        main()
    except (OSError, KeyError, ValueError, RuntimeError) as error:
        raise SystemExit(str(error))
