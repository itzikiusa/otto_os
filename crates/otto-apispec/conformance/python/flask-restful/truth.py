"""Prints the URL map and serves the application."""
import os

from werkzeug.serving import run_simple

from app import app

with open("routes.tsv", "w") as out:
    for rule in app.url_map.iter_rules():
        for method in sorted(rule.methods):
            automatic = method == "HEAD" and "GET" in rule.methods or method == "OPTIONS" and rule.provide_automatic_options
            kind = "implicit" if automatic or rule.endpoint == "static" else ""
            out.write(f"{method}\t{rule.rule}\t{kind}\n")
run_simple("127.0.0.1", int(os.environ["PORT"]), app, threaded=True)
