#!/usr/bin/env python3
"""Compare Opus and Neon on a private snapshot of the calling Chasm profile.

Run python3 scripts/search_compare.py in a Chasm agent, then open the printed
URL in a Chasm browser split. Ctrl-C discards the in-memory snapshot.
"""

import argparse
import json
import os
import re
import secrets
import sqlite3
import subprocess
import threading
import time
import unicodedata
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

LIMIT = 50
TOKENIZER = "tokenize='unicode61 remove_diacritics 2', prefix='1 2'"
PAGE = Path(__file__).with_suffix(".html")


def tokens(text):
    folded = unicodedata.normalize("NFD", text.lower())
    return re.findall(
        r"[^\W_]+", "".join(c for c in folded if not unicodedata.combining(c))
    )


def query_terms(query):
    # Match the whitespace phrases and final prefix in chasm_history::snippet.
    words = [parts for w in query.split() if (parts := tokens(w))][:8]
    expr = " ".join('"' + " ".join(word) + '"' for word in words)
    return (
        [t for word in words for t in word],
        expr,
        expr + ("*" if expr and not query[-1].isspace() else ""),
    )


def snapshot(session):
    paths = dict(
        line.split("=", 1)
        for line in subprocess.check_output(
            ["chasm", "ctl", "channel"], text=True
        ).splitlines()
    )
    agents = {
        a["session"]: a
        for line in subprocess.check_output(
            ["chasm", "agent", "list", "--json", "--archived"], text=True
        ).splitlines()
        if (a := json.loads(line))
    }
    return Index(Path(paths["data_dir"]), session, agents)


class Index:
    def __init__(self, root, session, agents):
        db = self.db = sqlite3.connect(":memory:", uri=True, check_same_thread=False)
        db.execute("PRAGMA temp_store=MEMORY")
        for name in ("chasm", "history"):
            db.execute(
                f"ATTACH ? AS {name}",
                ((root / f"{name}.sqlite").as_uri() + "?mode=ro",),
            )
        # Match the daemon's profile, hidden transcript, side chat and rewind rules.
        profile = db.execute(
            "SELECT profile_id FROM chasm.sessions WHERE session_id=?", (session,)
        ).fetchone()
        if not profile:
            raise ValueError("Unknown Chasm session for this channel")
        owners = {}
        for sid, harness, native in db.execute(
            """
            SELECT s.session_id, coalesce(s.harness,'claude'), p.provider_session_id
            FROM chasm.sessions s JOIN chasm.provider_sessions p USING(session_id)
            WHERE s.profile_id=? AND s.side_chat_of IS NULL AND NOT EXISTS (
              SELECT 1 FROM chasm.session_rewinds r WHERE r.session_id=s.session_id
              AND r.provider=p.provider_session_id)
        """,
            profile,
        ):
            if sid in agents:
                key = harness, native
                if key not in owners or agents[sid]["state"] != "archived":
                    owners[key] = agents[sid]

        self.rows = {}
        names = {}
        db.execute(
            "CREATE TABLE pool(id INTEGER PRIMARY KEY, doc INTEGER, title TEXT, place TEXT)"
        )
        db.execute("BEGIN")
        for tid, harness, native, title, place, last in db.execute(
            """
            SELECT s.id,s.harness,s.native_id,s.title,s.place,s.last_ms FROM history.sessions s
            WHERE s.profile_id=? AND NOT EXISTS (SELECT 1 FROM history.side_chats x
                WHERE x.harness=s.harness AND x.native_id=s.native_id)
            AND (NOT EXISTS (SELECT 1 FROM history.hidden h
                WHERE h.harness=s.harness AND h.native_id=s.native_id)
              OR EXISTS (SELECT 1 FROM history.kept k
                WHERE k.harness=s.harness AND k.native_id=s.native_id))
            ORDER BY last_ms DESC, s.id DESC
        """,
            profile,
        ):
            agent = owners.get((harness, native), {})
            doc = names.setdefault(agent.get("session", tid), tid)
            if doc not in self.rows:
                name = agent.get("title") or title
                self.rows[doc] = dict(
                    id=doc,
                    title=name,
                    place=place,
                    last=last,
                    harness=harness,
                    state=(
                        "archived"
                        if agent.get("state") == "archived"
                        else "open" if agent else "history"
                    ),
                )
            db.execute(
                "INSERT INTO pool VALUES(?,?,?,?)",
                (tid, doc, self.rows[doc]["title"], place),
            )

        # One FTS row per message for Opus, one per conversation for Neon.
        db.execute(
            f"CREATE VIRTUAL TABLE msgs USING fts5(text, doc UNINDEXED, role UNINDEXED, {TOKENIZER})"
        )
        db.execute(
            """INSERT INTO msgs(rowid,text,doc,role)
            SELECT i.id,i.text,p.doc,i.role FROM pool p CROSS JOIN history.items i
            ON i.session_id=p.id AND i.role IN (0,1)"""
        )
        for doc, first in db.execute(
            """SELECT doc, substr(text,1,1000) FROM msgs WHERE rowid IN
            (SELECT min(rowid) FROM msgs WHERE role=0 GROUP BY doc)"""
        ):
            self.rows[doc]["first"] = first
        db.commit()
        for name in ("history", "chasm"):
            db.execute(f"DETACH {name}")
        db.execute(
            f"""CREATE VIRTUAL TABLE docs USING fts5(
            title,place,prompts,replies, content='', {TOKENIZER})"""
        )
        db.execute(
            """INSERT INTO docs(rowid,title,place,prompts,replies)
            WITH body AS (
              SELECT doc,group_concat(text,char(10)) FILTER(WHERE role=0) AS prompts,
                group_concat(text,char(10)) FILTER(WHERE role=1) AS replies
              FROM msgs GROUP BY doc)
            SELECT p.id,p.title,p.place,prompts,replies
            FROM pool p LEFT JOIN body ON body.doc=p.id WHERE p.doc=p.id"""
        )
        db.commit()
        self.created = int(time.time() * 1000)

    def ids(self, expr):
        return {
            row[0]
            for row in self.db.execute(
                "SELECT rowid FROM docs WHERE docs MATCH ?", (expr,)
            )
        }

    def messages(self, expr):
        # Within each exactness level, prefer prompts and then newer messages.
        return {
            doc: (role, mid)
            for doc, role, mid in self.db.execute(
                """
            SELECT doc, role, max(rowid) FROM msgs WHERE msgs MATCH ?
            GROUP BY doc,role ORDER BY role DESC""",
                (expr,),
            )
        }

    def excerpt(self, mid, expr):
        return self.db.execute(
            """SELECT substr(snippet(msgs,0,'','',' … ',32),1,1000)
            FROM msgs WHERE rowid=? AND msgs MATCH ?""",
            (mid, expr),
        ).fetchone()[0]

    def search(self, query, opened=False):
        words, exact, expr = query_terms(query)
        messages = {}
        if expr:
            names = self.ids(f"title : ({expr})")
            whole = self.ids(f"title : ({exact})")
            places = self.ids(f"{{title place}} : ({expr})")
            whole_places = self.ids(f"{{title place}} : ({exact})")
            precise = self.ids(exact)
            messages = self.messages(expr)
            exact_messages = self.messages(exact) if expr != exact else messages
            if expr != exact:
                messages.update(exact_messages)
            scores = dict(
                self.db.execute(
                    """SELECT rowid,-bm25(docs,0,0,3,1)
                FROM docs WHERE docs MATCH ?""",
                    (expr,),
                )
            )
        opus, neon = [], []
        now = time.time() * 1000
        for doc in scores if expr else self.rows:
            row = self.rows[doc]
            active = row["state"] == "open"
            if opened and not active:
                continue
            recent = -row["last"]
            ties = (not active, recent, doc)
            if not expr:
                for results in (opus, neon):
                    results.append(((recent, doc), doc, "Recent"))
                continue

            # Opus compares the strongest evidence from any one field.
            # A whole prompt can compete with scattered name words.
            evidence = []
            if doc in messages:
                role, _ = messages[doc]
                if doc in exact_messages and not role:
                    tier = 3 if len(words) > 1 else 4
                else:
                    tier = 6 + 2 * (doc not in exact_messages) + role
                evidence.append((tier, "Reply" if role else "Prompt"))
            if doc in places:
                evidence.append((5, "Project"))
            if doc in names:
                title = tokens(row["title"])
                typing = expr != exact
                prefix = (
                    title[: len(words) - 1] == words[:-1]
                    and len(title) >= len(words)
                    and (
                        title[len(words) - 1].startswith(words[-1])
                        if typing
                        else title[len(words) - 1] == words[-1]
                    )
                )
                band = (
                    0 if title == words else 1 if prefix else 2 if doc in whole else 3
                )
                reason = [
                    "Exact name",
                    "Name starts with",
                    "Name words",
                    "Name prefix",
                ][band]
                positions = [
                    i
                    for i, t in enumerate(title)
                    if t in words or (typing and t.startswith(words[-1]))
                ]
                neon.append(
                    (
                        (0, band, len(title), min(positions, default=0), *ties),
                        doc,
                        reason,
                    )
                )
                adjacent = len(words) > 1 and any(
                    title[i : i + len(words)] == words for i in range(len(title))
                )
                evidence.append(([0, 1, 2 if adjacent else 3, 4][band], reason))
            if evidence:
                tier, reason = min(evidence)
                opus.append(((tier, *ties), doc, reason))
            if doc in names:
                continue

            age = max(0, now - row["last"]) / 86_400_000
            score = (
                scores[doc] * (1.25 if doc in precise else 1)
                + 1.5 / (1 + age / 14)
                + 0.5 * active
            )
            if doc in places:
                reason = "Project"
            elif doc in messages:
                reason = "Reply" if messages[doc][0] else "Prompt"
            else:
                reason = "Across fields"
            neon.append(
                (
                    (
                        1 if doc in whole_places else 2 if doc in places else 3,
                        -score,
                        recent,
                        doc,
                    ),
                    doc,
                    f"{reason} · {score:.2f}",
                )
            )

        def results(hits):
            hits.sort()
            return dict(
                total=len(hits),
                hits=[dict(id=doc, reason=why) for _, doc, why in hits[:LIMIT]],
            )

        a, b = results(opus), results(neon)
        rows = {}
        for hit in a["hits"] + b["hits"]:
            doc = hit["id"]
            if doc not in rows:
                rows[doc] = self.rows[doc].copy()
                if doc in messages:
                    _, mid = messages[doc]
                    rows[doc]["snippet"] = self.excerpt(mid, expr)
        # A visible hit may be much further down the other ranking.
        for label, hits in (("opus", opus), ("neon", neon)):
            for position, (_, doc, _) in enumerate(hits, 1):
                if doc in rows:
                    rows[doc][label] = position
        return dict(
            opus=a,
            neon=b,
            rows=rows,
            words=words,
            created=self.created,
            size=len(self.rows),
        )


def serve(session):
    index = snapshot(session)
    lock = threading.Lock()
    token = secrets.token_urlsafe(32)

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def send(self, body, mime):
            self.send_response(200)
            self.send_header("Content-Type", mime + "; charset=utf-8")
            self.send_header("Cache-Control", "no-store")
            self.send_header("Referrer-Policy", "no-referrer")
            self.send_header(
                "Content-Security-Policy",
                "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'",
            )
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            if self.path != "/" or self.headers.get("Host") != host:
                return self.send_error(404)
            self.send(PAGE.read_bytes(), "text/html")

        def do_POST(self):
            nonlocal index
            if (
                self.headers.get("Host") != host
                or self.headers.get("Origin") != "http://" + host
                or self.headers.get("X-Compare") != token
                or self.path not in ("/search", "/refresh")
            ):
                return self.send_error(403)
            try:
                length = int(self.headers["Content-Length"])
                if not 0 <= length <= 2048:
                    return self.send_error(413)
                query = self.rfile.read(length).decode()
                with lock:
                    if self.path == "/refresh":
                        fresh = snapshot(session)
                        index.db.close()
                        index = fresh
                    data = index.search(query, self.headers.get("X-Open") == "true")
                self.send(json.dumps(data).encode(), "application/json")
            except (BrokenPipeError, ConnectionResetError):
                pass
            except (
                sqlite3.Error,
                ValueError,
                TypeError,
                subprocess.SubprocessError,
                OSError,
            ):
                self.send_error(500)

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        host = f"127.0.0.1:{server.server_port}"
        print(f"http://{host}/#{token}", flush=True)
        server.serve_forever()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--session", default=os.environ.get("CHASM_SESSION"))
    args = parser.parse_args()
    if not args.session:
        parser.error(
            "Pass --session with the Chasm session ID of the profile to search"
        )
    serve(args.session)
