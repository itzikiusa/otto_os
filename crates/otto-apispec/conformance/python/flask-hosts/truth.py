"""Prints the URL map with its hosts and serves the application."""
import os

from werkzeug.serving import run_simple

from market import create_app

app = create_app()
with open("routes.tsv", "w") as out:
    for rule in app.url_map.iter_rules():
        host = (rule.host or "").replace("<", "{").replace(">", "}")
        for method in sorted(rule.methods):
            own = rule.endpoint == "static" or method == "HEAD" and "GET" in rule.methods
            own = own or method == "OPTIONS" and rule.provide_automatic_options
            out.write(f"{method}\t{rule.rule}\t{'implicit' if own else ''}\t{host}\n")
run_simple("127.0.0.1", int(os.environ["PORT"]), app, threaded=True)
