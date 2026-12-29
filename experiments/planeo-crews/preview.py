"""Read-only lab server. No filesystem browsing or remote destinations."""

from http.server import ThreadingHTTPServer, BaseHTTPRequestHandler
from pathlib import Path
import json, html

here = Path(__file__).resolve().parent
data = json.loads((here / "config/catalog.json").read_text())
pages = {}
for c in data["crews"]:
    for key in c["roster"]:
        vote = c["id"] == "demo-website"
        fields = {
            "crew": c["id"],
            "title": c["title"],
            "ticket": c["ticket"],
            "role": data["roles"][key]["name"],
            "mode": c["policy"],
            "goal": c["goal"],
            "repo": c["repository"],
            "app": "Vote frontend" if vote else "Checkout",
            "next": "Redis queue" if vote else "Payment",
            "end": "Worker" if vote else "Order result",
            "color": "#186550" if vote else "#3e49a0",
            "focus": "Vote image" if vote else "Payment image",
        }
        page = (here / "review.html").read_text()
        for name, value in fields.items():
            page = page.replace("@@" + name + "@@", html.escape(value))
        pages["/" + c["id"] + "/" + key] = page.encode()


class Viewer(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.headers.get("Host") != "127.0.0.1:25711" or self.path not in pages:
            return self.send_error(404)
        body = pages[self.path]
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header(
            "Content-Security-Policy",
            "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; form-action 'none'; frame-ancestors 'none'; base-uri 'none'",
        )
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


if __name__ == "__main__":
    print("38 local contexts • http://127.0.0.1:25711/demo-website/ui", flush=True)
    ThreadingHTTPServer(("127.0.0.1", 25711), Viewer).serve_forever()
