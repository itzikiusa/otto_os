"""Prints the URL maps and serves the application."""
import os

PORT = os.environ["PORT"]
os.environ["SERVER_NAME"] = f"127.0.0.1:{PORT}"

from werkzeug.serving import run_simple  # noqa: E402

from harbour import create_app  # noqa: E402
from harbour.partner import partner_app  # noqa: E402

app = create_app()
with open("routes.tsv", "w") as out:
    for prefix, one in (("", app), ("/partner", partner_app)):
        for rule in one.url_map.iter_rules():
            host = f"{rule.subdomain}.127.0.0.1:{PORT}" if rule.subdomain else ""
            for method in sorted(rule.methods):
                kind = ""
                if rule.endpoint == "static" or method == "HEAD" and "GET" in rule.methods:
                    kind = "implicit"
                elif method == "OPTIONS" and rule.provide_automatic_options:
                    kind = "implicit"
                elif rule.endpoint.endswith(".static"):
                    kind = "static"
                out.write(f"{method}\t{prefix}{rule.rule}\t{kind}\t{host}\n")
run_simple("127.0.0.1", int(PORT), app, threaded=True)
