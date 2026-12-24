from wsgiref.simple_server import make_server

from . import main

if __name__ == "__main__":
    make_server("127.0.0.1", 6543, main({})).serve_forever()
