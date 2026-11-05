#!/usr/bin/env python3
"""Run N browser provider tabs in Chromium until interrupted."""

import argparse
import asyncio
from urllib.parse import urlencode, urlsplit


def positive_integer(value):
    number = int(value)
    if number < 1:
        raise argparse.ArgumentTypeError("must be at least 1")
    return number


async def launch(args):
    try:
        from playwright.async_api import async_playwright
    except ImportError as error:
        raise SystemExit(
            "Install dependencies: pip install -r "
            "scripts/provider-requirements.txt\n"
            "Then run: python -m playwright install chromium"
        ) from error

    origin = urlsplit(args.broker)
    if origin.scheme not in ("http", "https") or not origin.netloc:
        raise SystemExit("--broker must be an HTTP or HTTPS URL")
    if origin.path not in ("", "/") or origin.query or origin.fragment:
        raise SystemExit("--broker must be an origin without a path")

    async with async_playwright() as playwright:
        browser = await playwright.chromium.launch(headless=not args.headed)
        context = await browser.new_context()
        pages = []
        try:
            for index in range(args.n):
                page = await context.new_page()
                query = urlencode({
                    "autostart": "1",
                    "name": f"browser-{index + 1}",
                })
                url = f"{args.broker.rstrip('/')}/provider/?{query}"
                response = await page.goto(url)
                if response is None or not response.ok:
                    raise RuntimeError(f"Failed to load provider: {url}")
                await page.wait_for_function(
                    "document.querySelector('#status')?.textContent "
                    "=== 'Waiting for work' || "
                    "document.querySelector('#status')?.textContent "
                    "=== 'Executing'"
                )
                pages.append(page)
                print(f"Started provider {index + 1}: {url}", flush=True)
            print("Press Ctrl-C to stop providers.", flush=True)
            while browser.is_connected() and context.pages:
                await asyncio.sleep(1)
        finally:
            # Let current jobs finish before closing their browser tabs.
            for page in pages:
                if not page.is_closed():
                    await page.evaluate(
                        "document.querySelector('#stop')?.click()"
                    )
            for page in pages:
                if not page.is_closed():
                    try:
                        await page.wait_for_function(
                            "document.querySelector('#status')?.textContent "
                            "=== 'Stopped'",
                            timeout=45_000,
                        )
                    except Exception:
                        print("Provider did not stop within 45 seconds.")
            await browser.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("n", type=positive_integer)
    parser.add_argument("--broker", default="http://127.0.0.1:42069")
    parser.add_argument("--headed", action="store_true")
    args = parser.parse_args()
    try:
        asyncio.run(launch(args))
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
