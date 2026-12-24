# SPDX-License-Identifier: AGPL-3.0-only
# Copyright (C) Ember contributors. See LICENSE.
"""Check an Ember receipt from your own server. Standard library only.

    from accept_ember import Ember

    ember = Ember("https://ember.example.org")
    receipt = ember.check(link)
    receipt.status, receipt.time.verified_secs, receipt.holds

Two rules keep a program key safe, whatever link a submitter pastes in:
  1. Every request goes to the server you set. A link only supplies an id.
  2. Redirects are never followed.

The JavaScript library next door (../js) behaves the same way.
"""

from __future__ import annotations

import json
import re
import time
import urllib.error
import urllib.request
from dataclasses import dataclass, field
from datetime import datetime, timedelta, timezone
from typing import Any, List, Optional, Tuple
from urllib.parse import urlsplit

__all__ = [
    "Ember",
    "EmberError",
    "ProgramView",
    "Receipt",
    "ReceiptTime",
    "duration",
    "hours",
    "parse_receipt_link",
    "status_text",
]

# Receipts are capped at 16 MB on the server; the reply adds a little to that.
_MAX_BYTES = 24 * 1024 * 1024
# When a receipt doesn't say which week it is for, look back this many weeks.
_WEEKS_BACK = 4


class EmberError(Exception):
    """A check that couldn't be done.

    ``code`` is one of:

    - ``config``: the client was set up wrong
    - ``bad_link``: not a receipt link or id
    - ``wrong_server``: a link to some other server (nothing was sent to it)
    - ``not_found``: the server has no such receipt
    - ``bad_key``: the program key is unknown, revoked, or another program's
    - ``rate_limited``: too many requests, see ``retry_after_secs``
    - ``unreachable``: no answer, or not in time
    - ``bad_response``: an answer this library doesn't understand

    ``temporary`` is true when the same check may work later.
    """

    def __init__(self, code: str, message: str, retry_after_secs: Optional[int] = None):
        super().__init__(message)
        self.code = code
        self.retry_after_secs = retry_after_secs
        self.temporary = code in ("rate_limited", "unreachable")


@dataclass
class ReceiptTime:
    claimed_secs: int = 0
    #: The person's own time, as the server worked it out from the log.
    person_secs: int = 0
    #: Time the AI ran with no sign of the person. Shown, never counted.
    ai_alone_secs: int = 0
    #: The time that counts: checked by the server, counted once, 0 while held.
    #: With a program key this is your program's number, holds you released included.
    verified_secs: int = 0


@dataclass
class ProgramView:
    """Your program's own view of the receipt. Only there with a program key."""

    slug: str
    #: Whether the receipt is on your program's review list.
    listed: bool = False
    #: ``not_on_roster``, ``other_project`` or ``not_found`` when it isn't.
    not_listed_because: Optional[str] = None
    #: ``pending``, ``approved`` or ``rejected``. None when not listed.
    state: Optional[str] = None
    approved_secs: Optional[int] = None
    can_release: bool = False
    released_at: Optional[datetime] = None
    crew: Optional[str] = None
    team: Optional[str] = None


@dataclass
class Receipt:
    id: str
    #: The receipt page, built from your own server setting.
    url: str
    #: ``verified``, ``held``, ``released``, ``unverified`` or ``suspended``.
    status: str
    #: Whose receipt it is on Ember. It may not be your submitter: compare the two.
    username: str
    #: With a program key this is a private project's real name, so when
    #: ``private`` is true show it to your organizers only.
    project: str = ""
    private: bool = False
    submitted_at: Optional[datetime] = None
    #: (from, to), or None for a private project: Ember doesn't say.
    window: Optional[Tuple[datetime, datetime]] = None
    time: ReceiptTime = field(default_factory=ReceiptTime)
    #: Each one stops verified time. Escape before showing in a page.
    holds: List[str] = field(default_factory=list)
    #: For a reviewer to read. They never stop time. Escape before showing.
    notes: List[str] = field(default_factory=list)
    #: None without a program key. For your organizers only: anyone can paste
    #: anyone's link, so build a submitter's page from a check without a key.
    program: Optional[ProgramView] = None


class _NoRedirects(urllib.request.HTTPRedirectHandler):
    """Turns a redirect into an HTTPError, so a key never follows one."""

    def redirect_request(self, *args: Any, **kwargs: Any) -> None:
        return None


def _origin(server: str) -> str:
    try:
        url = urlsplit(server)
        host, port = url.hostname, url.port
    except (ValueError, AttributeError, TypeError):
        host, port, url = None, None, None
    if not host or url is None or url.scheme not in ("http", "https") or re.search(r"[\s\\]", server):
        raise EmberError("config", "server must be a full address, like https://ember.example.org")
    if url.scheme == "http" and host not in ("localhost", "127.0.0.1", "::1"):
        raise EmberError("config", "server must start with https:// (http:// only works for localhost)")
    if url.path not in ("", "/") or "?" in server or "#" in server or "@" in url.netloc:
        raise EmberError("config", "server must be only the address, with nothing after the host")
    return _join(url.scheme, host, port)


def _join(scheme: str, host: str, port: Optional[int]) -> str:
    name = f"[{host}]" if ":" in host else host
    default = {"http": 80, "https": 443}.get(scheme)
    return f"{scheme}://{name}" if port in (None, default) else f"{scheme}://{name}:{port}"


def parse_receipt_link(link_or_id: str, server: str) -> str:
    """The receipt id in a link to ``server`` (or a bare id). Sends nothing."""
    origin = _origin(server)
    text = link_or_id.strip() if isinstance(link_or_id, str) else ""
    if re.fullmatch(r"[0-9a-fA-F]{32}", text):
        return text.lower()
    bad = EmberError(
        "bad_link",
        f"That isn't a receipt link. It should look like {origin}/s/ and then 32 letters and digits.",
    )
    if len(text) > 2_000 or not re.fullmatch(r"https?://[^\s\\]+", text, re.IGNORECASE):
        raise bad
    try:
        url = urlsplit(text)
        host, port = url.hostname, url.port
    except ValueError:
        raise bad from None
    if not host or "@" in url.netloc:
        raise bad
    if _join(url.scheme.lower(), host, port) != origin:
        raise EmberError(
            "wrong_server",
            f"That link is to another server. This program takes receipts from {origin}.",
        )
    found = re.fullmatch(r"/(?:s|api/submissions)/([0-9a-fA-F]{32})/?", url.path, re.IGNORECASE)
    if not found:
        raise bad
    return found.group(1).lower()


class Ember:
    """Checks receipts on one Ember server.

    ``program`` and ``program_key`` are optional and go together. With them, a
    receipt also carries your program's own view. Keep the key on the server
    side: read it from the environment, and never put it in a page or a repo.
    """

    def __init__(
        self,
        server: str,
        program: Optional[str] = None,
        program_key: Optional[str] = None,
        timeout_secs: float = 20,
    ):
        self.server = _origin(server)
        self.program = program or None
        self._key = program_key or None
        self._timeout = timeout_secs
        if bool(self.program) != bool(self._key):
            raise EmberError("config", "program and program_key go together: set both, or neither")
        if self.program and not re.fullmatch(r"[a-z0-9][a-z0-9-]{1,39}", self.program):
            raise EmberError("config", "program must be the slug: 2 to 40 of a-z, 0-9 and -")
        if self._key and not re.fullmatch(r"[\x21-\x7e]{8,200}", self._key):
            raise EmberError("config", "program_key has a space or another character a key never has")
        self._opener = urllib.request.build_opener(_NoRedirects)

    def __repr__(self) -> str:
        return f"Ember(server={self.server!r}, program={self.program!r})"

    def check(self, link_or_id: str) -> Receipt:
        """Check one receipt, given its link or its 32-character id."""
        rid = parse_receipt_link(link_or_id, self.server)
        receipt = _read_public(self._get(f"/api/submissions/{rid}", False), rid, self.server)
        if self.program:
            if receipt.status == "suspended":
                receipt.program = ProgramView(self.program, not_listed_because="not_found")
            else:
                self._add_program(receipt, self.program)
        return receipt

    def _add_program(self, receipt: Receipt, slug: str) -> None:
        base = f"/api/programs/{slug}"
        for week in _weeks_to_search(receipt):
            rows = _list(self._get(f"{base}/submissions?week={week}", True), "submissions")
            for row in rows:
                if row.get("id") == receipt.id:
                    _use_row(receipt, slug, row)
                    return
        crews = _list(self._get(f"{base}/crews", True), "crews")
        members = [m for c in crews for m in _list(c, "members")]
        member = next((m for m in members if m.get("username") == receipt.username), None)
        if member is None:
            why = "not_on_roster"
        elif not member.get("project") or (
            not receipt.private and member["project"] != receipt.project
        ):
            why = "other_project"
        else:
            why = "not_found"
        receipt.program = ProgramView(slug, not_listed_because=why)

    def _get(self, path: str, with_key: bool) -> Any:
        """GET one JSON document from the configured server."""
        headers = {"Accept": "application/json", "User-Agent": "accept-ember/0.1"}
        if with_key:
            headers["Authorization"] = f"Bearer {self._key}"
        request = urllib.request.Request(self.server + path, headers=headers)
        deadline = time.monotonic() + self._timeout
        try:
            with self._opener.open(request, timeout=self._timeout) as res:
                if res.status != 200:
                    raise _bad_response()
                body = bytearray()
                while True:
                    chunk = res.read1(65_536)
                    if not chunk:
                        break
                    body += chunk
                    if len(body) > _MAX_BYTES:
                        raise _bad_response()
                    if time.monotonic() > deadline:
                        raise TimeoutError
        except urllib.error.HTTPError as e:
            code, retry = e.code, e.headers.get("retry-after", "")
            e.close()
            raise _refusal(code, retry, with_key) from None
        except EmberError:
            raise
        except Exception:
            # The original error is left out on purpose: it can hold the request.
            raise EmberError(
                "unreachable", f"Couldn't reach {self.server}. Try again in a little while."
            ) from None
        try:
            return json.loads(body)
        except ValueError:
            raise _bad_response() from None


def _refusal(status: int, retry_after: str, with_key: bool) -> EmberError:
    if status == 429:
        secs = int(retry_after) if retry_after.isdecimal() and int(retry_after) > 0 else 60
        return EmberError(
            "rate_limited", "Ember is getting too many requests. Try again in a minute.", secs
        )
    if with_key and status == 401:
        return EmberError("bad_key", "Ember doesn't know this program key, or it was revoked.")
    if with_key and status == 403:
        return EmberError("bad_key", "This program key isn't for this program.")
    if status == 404 and with_key:
        return EmberError(
            "bad_response", "This Ember server doesn't have the program pages this kit needs."
        )
    if status == 404:
        return EmberError(
            "not_found",
            "Ember has no receipt with that id. Was it deleted, or cut short when pasted?",
        )
    if status >= 500:
        return EmberError(
            "unreachable", "Ember had a problem of its own. Try again in a little while."
        )
    return _bad_response()


def _bad_response() -> EmberError:
    return EmberError(
        "bad_response",
        "The server's answer wasn't an Ember receipt. Is the server address right?",
    )


def _read_public(v: Any, rid: str, server: str) -> Receipt:
    if not isinstance(v, dict) or v.get("id") != rid or not isinstance(v.get("username"), str):
        raise _bad_response()
    receipt = Receipt(rid, f"{server}/s/{rid}", "suspended", v["username"])
    if v.get("suspended") is True:
        return receipt
    review = v.get("review")
    if (
        not isinstance(review, dict)
        or not isinstance(v.get("held"), bool)
        or not isinstance(v.get("project"), str)
    ):
        raise _bad_response()
    receipt.project = v["project"]
    receipt.private = v.get("private") is True
    receipt.submitted_at = _date(v.get("created_at"))
    # `receipt` is null when the project, or one its time was moved from, is private.
    log = v.get("receipt") or {}
    start, end = _date(log.get("from")), _date(log.get("to"))
    if start and end:
        receipt.window = (start, end)
    receipt.time = ReceiptTime(
        claimed_secs=_secs(review.get("claimed_secs")),
        person_secs=_secs(review.get("recomputed_secs")),
        ai_alone_secs=_secs(review.get("agent_alone_secs")),
        verified_secs=_secs(v.get("verified_secs")),
    )
    receipt.holds = _strings(review.get("flags"))
    receipt.notes = _strings(review.get("notes", []))
    receipt.status = _status(v["held"], receipt.time.verified_secs)
    return receipt


def _use_row(receipt: Receipt, slug: str, row: dict) -> None:
    state = row.get("state")
    if not isinstance(row.get("held"), bool) or state not in ("pending", "approved", "rejected"):
        raise _bad_response()
    released_at = _date(row.get("released_at"))
    if isinstance(row.get("project"), str):
        receipt.project = row["project"]
    receipt.time.verified_secs = _secs(row.get("verified_secs"))
    receipt.holds = _strings(row.get("flags"))
    receipt.notes = _strings(row.get("notes"))
    receipt.status = _status(row["held"], receipt.time.verified_secs)
    if released_at and not row["held"]:
        receipt.status = "released"
    receipt.program = ProgramView(
        slug,
        listed=True,
        state=state,
        approved_secs=(
            _secs((row.get("decision") or {}).get("approved_secs")) if state == "approved" else None
        ),
        can_release=row.get("can_release") is True,
        released_at=released_at,
        crew=row.get("crew"),
        team=row.get("team"),
    )


def _status(held: bool, verified_secs: int) -> str:
    if held:
        return "held"
    return "verified" if verified_secs > 0 else "unverified"


def _weeks_to_search(receipt: Receipt) -> List[str]:
    """A date in each week to ask the review list for.

    The list goes by the week a receipt's window ends in. When that isn't
    known, start from the day it was sent and go back.
    """
    if receipt.window:
        return [receipt.window[1].strftime("%Y-%m-%d")]
    sent = receipt.submitted_at or datetime.now(timezone.utc)
    return [(sent - timedelta(weeks=i)).strftime("%Y-%m-%d") for i in range(_WEEKS_BACK + 1)]


def _list(v: Any, name: str) -> List[dict]:
    rows = v.get(name) if isinstance(v, dict) else None
    if not isinstance(rows, list) or not all(isinstance(r, dict) for r in rows):
        raise _bad_response()
    return rows


def _secs(v: Any) -> int:
    if isinstance(v, bool) or not isinstance(v, int):
        raise _bad_response()
    return v


def _strings(v: Any) -> List[str]:
    if not isinstance(v, list) or not all(isinstance(s, str) for s in v):
        raise _bad_response()
    return v


def _date(v: Any) -> Optional[datetime]:
    if isinstance(v, bool) or not isinstance(v, (int, float)):
        return None
    try:
        return datetime.fromtimestamp(v, timezone.utc)
    except (OverflowError, ValueError, OSError):
        return None


def duration(secs: float) -> str:
    """7800 -> "2h 10m" """
    h, m = divmod(int(max(0, secs) // 60), 60)
    if h == 0:
        return f"{m}m"
    return f"{h}h" if m == 0 else f"{h}h {m}m"


def hours(secs: float) -> float:
    """7800 -> 2.17"""
    return int(secs / 36 + 0.5) / 100


def status_text(r: Receipt) -> str:
    """One plain sentence on where the receipt stands."""
    verified, claimed = duration(r.time.verified_secs), duration(r.time.claimed_secs)
    if r.status == "verified":
        return f"{verified} verified of {claimed} claimed."
    if r.status == "released":
        return f"Hold released by your program: {verified} verified of {claimed} claimed."
    if r.status == "held":
        return f"Held: a reviewer needs to look before any of the {claimed} claimed can count."
    if r.status == "unverified":
        return f"No holds, but none of the {claimed} claimed is verified. The notes say why."
    return "This Ember account is suspended, so its receipts are hidden."
