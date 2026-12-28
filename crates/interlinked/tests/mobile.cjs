const { chromium } = require(process.env.PLAYWRIGHT_MODULE || "playwright");
const assert = require("node:assert/strict");
async function run() {
  const url = new URL(process.env.DEMO_PAIRING);
  assert.equal(url.hostname, "127.0.0.1");
  const browser = await chromium.launch({
    channel: process.env.CHROME_CHANNEL || "chrome",
  });
  try {
    const page = await browser.newPage({
      viewport: { width: 390, height: 844 },
      isMobile: true,
      hasTouch: true,
    });
    page.setDefaultTimeout(7500);
    const errors = [];
    page.on("pageerror", (error) => errors.push(error.message));
    page.on("console", (message) => {
      if (message.type() === "error") console.error(message.text());
    });
    await page.addInitScript(() => {
      const Socket = window.WebSocket;
      let lost;
      window.WebSocket = class extends Socket {
        constructor(...args) {
          super(...args);
          this.addEventListener("message", (event) => {
            const response = JSON.parse(event.data);
            if (
              lost &&
              response.requestId === lost &&
              response.exit?._tag === "Success"
            ) {
              event.stopImmediatePropagation();
              this.close();
            }
          });
        }
        send(data) {
          const frame = JSON.parse(data);
          if (!lost && frame.payload?.text === "Mobile fixture")
            lost = frame.id;
          super.send(data);
        }
      };
    });
    await page.goto(url.href);
    assert.equal(new URL(page.url()).hash, "");
    await page.click("#join");
    await page
      .locator(".session")
      .filter({ hasText: "Fix flaky webhook" })
      .first()
      .click();
    await page.waitForSelector("#feed article");
    const draft = page.locator("#draft");
    await draft.fill("Mobile fixture");
    await page.reload();
    await page.waitForSelector("#feed article");
    assert.equal(await draft.inputValue(), "Mobile fixture");
    await page.click("#send");
    await page.waitForSelector("#pending button");
    await page.waitForFunction(() =>
      document.querySelector("#connection").textContent.startsWith("Live"),
    );
    await page.getByRole("button", { name: "Retry", exact: true }).click();
    await page.waitForFunction(() => !document.querySelector("#draft").value);
    await page.click("#status");
    await page.waitForFunction(() =>
      document.querySelector("#connection").textContent.startsWith("Live"),
    );
    assert.equal(await draft.inputValue(), "");
    await page.click("#more");
    assert.equal(await page.getByText("Terminal", { exact: true }).count(), 0);
    assert.equal(
      await page.getByText("Browse files", { exact: true }).count(),
      0,
    );
    await page.click("#close");
    assert.equal(
      await page.evaluate(() => document.documentElement.scrollWidth),
      390,
    );
    await page.click("#back");
    await page.click("#new");
    await page.waitForSelector("dialog select option", { state: "attached" });
    await page.click("#close");
    await page.setViewportSize({ width: 1024, height: 820 });
    await page
      .locator(".session")
      .filter({ hasText: "Fix flaky webhook" })
      .first()
      .click();
    await page.waitForSelector("#feed article");
    await page.getByText("Mobile fixture", { exact: true }).first().waitFor();
    await page.click("#new");
    await page.fill("dialog textarea", "Fresh mobile Session");
    await page.click("dialog button.primary");
    await page
      .getByText("Fresh mobile Session", { exact: true })
      .first()
      .waitFor();
    assert.deepEqual(errors, []);
  } finally {
    await browser.close();
  }
}
run().catch((e) => {
  console.error(e);
  process.exitCode = 1;
});
