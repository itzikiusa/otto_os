import asyncio

from .server import make_server


async def main():
    server, _ = make_server()
    server.listen(8888)
    await asyncio.Event().wait()


asyncio.run(main())
