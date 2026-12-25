import Foundation

/// Files the demo workspace shows: one per kind of highlighting, long
/// enough to scroll, with lines long enough to wrap.
enum SampleCode {
    static let html = #"""
        <!DOCTYPE html>
        <html lang="en">
        <head>
          <meta charset="utf-8">
          <meta name="viewport" content="width=device-width, initial-scale=1">
          <title>Checkout · Northwind</title>
          <link rel="stylesheet" href="/static/checkout.css">
          <!-- The cart is rendered on the server; the script only wires the buttons. -->
          <style>
            .cart { display: grid; gap: 12px; max-width: 640px; margin: 0 auto; }
            .line-item[data-state="removed"] { opacity: 0.4; text-decoration: line-through; }
            @media (max-width: 480px) { .cart { padding: 0 16px; } }
          </style>
        </head>
        <body class="checkout" data-currency="USD">
          <header class="site-header">
            <a href="/" class="logo" aria-label="Northwind home"><img src="/static/logo.svg" alt="" width="120" height="32"></a>
            <nav>
              <a href="/orders">Orders</a>
              <a href="/account" class="account-link">Account</a>
            </nav>
          </header>

          <main id="cart" class="cart">
            <h1>Your cart</h1>
            <ul class="line-items">
              <li class="line-item" data-sku="NW-1042" data-price="2400">
                <span class="name">Field notebook, dot grid</span>
                <input type="number" name="qty" value="2" min="0" max="99" aria-label="Quantity of Field notebook">
                <button type="button" class="remove" data-action="remove">Remove</button>
              </li>
              <li class="line-item" data-sku="NW-2210" data-price="1150">
                <span class="name">Brass pen clip</span>
                <input type="number" name="qty" value="1" min="0" max="99" aria-label="Quantity of Brass pen clip">
                <button type="button" class="remove" data-action="remove">Remove</button>
              </li>
            </ul>
            <p class="total">Total: <strong id="total">$59.50</strong></p>
            <form method="post" action="/checkout/confirm">
              <input type="hidden" name="csrf" value="{{ csrf_token }}">
              <button type="submit" class="primary">Pay now</button>
            </form>
          </main>

          <script type="module">
            const cents = (n) => `$${(n / 100).toFixed(2)}`;
            function recount() {
              let total = 0;
              for (const item of document.querySelectorAll(".line-item:not([data-state='removed'])")) {
                const qty = Number(item.querySelector("input[name=qty]").value);
                total += qty * Number(item.dataset.price);
              }
              document.getElementById("total").textContent = cents(total);
            }
            document.addEventListener("click", (event) => {
              if (event.target.dataset.action !== "remove") return;
              event.target.closest(".line-item").dataset.state = "removed";
              recount();
            });
            document.addEventListener("input", recount);
          </script>
        </body>
        </html>
        """#

    static let python = #"""
        """Load test for the checkout service: replays a day of carts at a chosen rate."""

        from __future__ import annotations

        import argparse
        import asyncio
        import json
        import statistics
        import time
        from dataclasses import dataclass, field
        from pathlib import Path

        import httpx

        DEFAULT_BASE_URL = "http://localhost:8080"
        # Carts larger than this are split, as the storefront does.
        MAX_ITEMS_PER_CART = 40


        @dataclass
        class Result:
            """One request: how long it took, and how it ended."""

            status: int
            seconds: float
            error: str | None = None


        @dataclass
        class Report:
            results: list[Result] = field(default_factory=list)

            @property
            def failures(self) -> int:
                return sum(1 for r in self.results if r.status >= 500 or r.error is not None)

            def percentile(self, p: float) -> float:
                times = sorted(r.seconds for r in self.results)
                if not times:
                    return 0.0
                index = min(len(times) - 1, int(round(p / 100 * (len(times) - 1))))
                return times[index]

            def summary(self) -> str:
                ok = len(self.results) - self.failures
                return (
                    f"{len(self.results)} requests, {ok} ok, {self.failures} failed; "
                    f"p50 {self.percentile(50) * 1000:.0f} ms, p95 {self.percentile(95) * 1000:.0f} ms, p99 {self.percentile(99) * 1000:.0f} ms"
                )


        def load_carts(path: Path) -> list[dict]:
            """Read one cart per line, skipping blank lines and comments ('#')."""
            carts = []
            for number, line in enumerate(path.read_text().splitlines(), start=1):
                line = line.strip()
                if not line or line.startswith("#"):
                    continue
                try:
                    cart = json.loads(line)
                except json.JSONDecodeError as error:
                    raise SystemExit(f"{path}:{number}: not JSON ({error.msg})") from error
                for start in range(0, len(cart["items"]), MAX_ITEMS_PER_CART):
                    carts.append({**cart, "items": cart["items"][start : start + MAX_ITEMS_PER_CART]})
            return carts


        async def checkout(client: httpx.AsyncClient, cart: dict, report: Report) -> None:
            started = time.perf_counter()
            try:
                response = await client.post("/v1/checkout", json=cart, timeout=10.0)
                report.results.append(Result(response.status_code, time.perf_counter() - started))
            except httpx.HTTPError as error:
                report.results.append(Result(0, time.perf_counter() - started, error=type(error).__name__))


        async def run(base_url: str, carts: list[dict], rate: float, concurrency: int) -> Report:
            """Send the carts at `rate` per second, at most `concurrency` at once."""
            report = Report()
            gate = asyncio.Semaphore(concurrency)
            async with httpx.AsyncClient(base_url=base_url, headers={"User-Agent": "checkout-load/1.0"}) as client:

                async def one(cart: dict) -> None:
                    async with gate:
                        await checkout(client, cart, report)

                tasks = []
                for i, cart in enumerate(carts):
                    tasks.append(asyncio.create_task(one(cart)))
                    await asyncio.sleep(1 / rate if rate > 0 else 0)
                    if i and i % 500 == 0:
                        print(f"  {i} sent, {report.failures} failed so far", flush=True)
                await asyncio.gather(*tasks)
            return report


        def main() -> None:
            parser = argparse.ArgumentParser(description=__doc__)
            parser.add_argument("carts", type=Path, help="a file of carts, one JSON object per line")
            parser.add_argument("--base-url", default=DEFAULT_BASE_URL)
            parser.add_argument("--rate", type=float, default=20.0, help="carts per second (0: as fast as possible)")
            parser.add_argument("--concurrency", type=int, default=16)
            args = parser.parse_args()

            carts = load_carts(args.carts)
            print(f"Replaying {len(carts)} carts against {args.base_url} at {args.rate:g}/s")
            report = asyncio.run(run(args.base_url, carts, args.rate, args.concurrency))
            print(report.summary())
            if report.failures:
                slowest = max(report.results, key=lambda r: r.seconds)
                print(f"slowest: {slowest.seconds:.2f} s ({slowest.status or slowest.error})")
                raise SystemExit(1)


        if __name__ == "__main__":
            main()
        """#
}

/// What the sample threads read, write and run.
extension SampleCode {
    static let webhookWorker = """
        import { claim, markDone, markDropped, retry } from "./store";
        import { deliver } from "./deliver";

        /** Delivers what is due, a hundred at a time. */
        export async function tick() {
          const events = await claim(100);
          await Promise.all(events.map(handle));
        }

        async function handle(event: WebhookEvent) {
          const ok = await deliver(event);
          if (ok) return markDone(event.id);
          if (!ok) {
            if (event.attempts >= 3) return markDropped(event.id);
            await retry(event);
          }
        }
        """

    static let webhookStore = """
        import { db } from "../db";

        export async function claim(limit: number) {
          return db.many(
            `SELECT * FROM webhook_events WHERE status = 'pending' LIMIT 100`,
          );
        }

        export async function markDropped(id: string) {
          await db.none(
            `UPDATE webhook_events SET status = 'dropped' WHERE id = $1`,
            [id],
          );
        }
        """

    static let webhookMigration = """
        -- When an event that failed is tried again.
        ALTER TABLE webhook_events
          ADD COLUMN next_attempt_at timestamptz NOT NULL DEFAULT now();

        CREATE INDEX webhook_events_due
          ON webhook_events (next_attempt_at)
          WHERE status = 'pending';

        -- Last week's dropped events go back in the queue.
        UPDATE webhook_events
           SET status = 'pending', attempts = 0
         WHERE status = 'dropped'
           AND created_at > now() - interval '7 days';
        """

    static let webhookTestsFailing = """
         ✓ src/webhooks/store.test.ts (4 tests) 102ms
         ❯ src/webhooks/worker.test.ts (12 tests | 2 failed) 5031ms
           × tries again after 30 seconds 5002ms
             → Test timed out in 5000ms.
           × drops an event after the sixth attempt 12ms
             → expected 'pending' to be 'dropped'

         Test Files  1 failed | 1 passed (2)
              Tests  2 failed | 14 passed (16)
           Duration  5.61s
        """

    static let checkoutSpec = """
        test("pays with saved card", async ({ page }) => {
          await page.goto("/checkout");
          await page.getByLabel("Promo code").fill("SPRING15");
          await page.getByRole("button", { name: "Apply" }).click();
          await page.getByRole("button", { name: "Pay $75.60" }).click();
          await expect(page.getByText("Thank you")).toBeVisible();
        });
        """

    static let dockerfile = """
        FROM node:18-bookworm-slim AS build
        WORKDIR /app
        COPY package.json pnpm-lock.yaml ./
        RUN corepack enable && pnpm install --frozen-lockfile
        COPY . .
        RUN pnpm build
        """

    static let packageJSON = """
        {
          "name": "@northwind/api",
          "engines": {
            "node": ">=18"
          },
          "scripts": {
            "dev": "tsx watch src/main.ts",
            "test": "vitest run"
          }
        }
        """

    static let upload = """
        import { createReadStream } from "node:fs";
        import { Readable } from "node:stream";

        /** Sends a file to the store without holding it in memory. */
        export async function upload(url: string, file: string) {
          const response = await fetch(url, {
            method: "PUT",
            body: createReadStream(file),
          });
          if (!response.ok) throw new Error(`upload: ${response.status}`);
        }
        """

    static let sign = """
        import { createHash, timingSafeEqual } from "node:crypto";

        /** A short digest of a document, kept beside it. */
        export function digest(document: Buffer) {
          const hash = createHash("md4");
          hash.update(document);
          return hash.digest("hex").slice(0, 16);
        }
        """

    static let authRoutes = """
        import { Router } from "express";
        import { verify } from "./password";
        import { startSession } from "./session";

        export const router = Router();

        router.post("/login", async (req, res) => {
          const user = await verify(req.body);
          if (!user) return res.status(401).end();
          await startSession(res, user);
          res.json({ id: user.id });
        });
        """

    static let limiter = """
        import { redis } from "../redis";

        /**
         * Whether `key` may try again: at most `limit` times in any
         * `windowSecs` seconds. Counts the try.
         */
        export async function allow(key: string, limit = 5, windowSecs = 60) {
          const now = Date.now();
          const tries = `tries:${key}`;
          const [, , count] = await redis
            .multi()
            .zremrangebyscore(tries, 0, now - windowSecs * 1000)
            .zadd(tries, now, `${now}:${Math.random()}`)
            .zcard(tries)
            .expire(tries, windowSecs)
            .exec();
          return Number(count?.[1]) <= limit;
        }
        """

    static let limiterTest = """
        import { describe, expect, it } from "vitest";
        import { allow } from "../../src/auth/limiter";

        describe("allow", () => {
          it("lets five through and stops the sixth", async () => {
            for (let i = 0; i < 5; i++) expect(await allow("ip:1")).toBe(true);
            expect(await allow("ip:1")).toBe(false);
          });

          it("counts each key by itself", async () => {
            expect(await allow("ip:2")).toBe(true);
          });
        });
        """

    static let useCart = """
        import { useEffect, useState } from "react";
        import { subtotal } from "./money";
        import { applyPromo } from "./promo";

        /** The cart's lines and what they come to. */
        export function useCart(lines: Line[], code?: string) {
          const [total, setTotal] = useState(subtotal(lines));

          useEffect(() => {
            setTotal(subtotal(lines));
            if (code) applyPromo(lines, code).then(setTotal);
          }, [lines, code]);

          return { lines, total };
        }
        """

    static let useCartFixed = """
          const [total, setTotal] = useState<Money | null>(code ? null : subtotal(lines));

          useEffect(() => {
            let current = true;
            const priced = code ? applyPromo(lines, code) : Promise.resolve(subtotal(lines));
            priced.then((next) => {
              // A slower answer to an older cart must not win.
              if (current) setTotal(next);
            });
            return () => {
              current = false;
            };
          }, [lines, code]);

          return { lines, total, isPricing: total === null };
        """

    static let useCartBroken = """
          const [total, setTotal] = useState(subtotal(lines));

          useEffect(() => {
            setTotal(subtotal(lines));
            if (code) applyPromo(lines, code).then(setTotal);
          }, [lines, code]);

          return { lines, total };
        """
}
