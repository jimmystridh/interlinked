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
    const session = page
      .locator(".session")
      .filter({ hasText: "Fix flaky webhook" })
      .locator("button");
    const live = () =>
      page.waitForFunction(() =>
        document.querySelector("#connection").classList.contains("live"),
      );
    const send = page.getByRole("button", { name: "Send", exact: true });
    await page.goto(url.href);
    assert.equal(new URL(page.url()).hash, "");
    assert.match(await page.inputValue("#code"), /^\d{4} \d{4} \d{4}$/);
    await page.fill("#name", "Test phone");
    await page.click("#join button");
    await session.first().waitFor();
    await page.click("#new");
    const dialog = page.locator("dialog").last();
    await dialog.getByLabel("Project").selectOption("scratch");
    assert.equal(await dialog.getByLabel("Permissions").inputValue(), "approval-required");
    assert.equal(await dialog.getByLabel("Permissions").isDisabled(), true);
    assert.deepEqual(
      await dialog.getByLabel("Permissions").locator("option").allTextContents(),
      ["Ask first", "Edit files", "Automatic", "Full access"],
    );
    await dialog.getByLabel("Close", { exact: true }).click();
    await page.click("#navigate");
    await dialog.getByText("New Idea", { exact: true }).click();
    await dialog.getByLabel("Board").selectOption({ label: "Interlinked" });
    await dialog.getByLabel("Idea", { exact: true }).fill("Phone fixture idea");
    await dialog.getByText("Save idea").click();
    await page.click("#navigate");
    await dialog.getByText("Boards", { exact: true }).click();
    await dialog.getByText("Interlinked", { exact: true }).click();
    await dialog.getByText("Phone fixture idea").click();
    for (let i = 0; i < 3; i++)
      await dialog.getByLabel("Close", { exact: true }).click();
    await session.click();
    await page.waitForSelector("#feed article");
    await page.locator("#work > summary").click();
    await page
      .locator("#work")
      .getByText("Run the tests ten times")
      .last()
      .waitFor();
    if (process.env.SCREENSHOTS)
      await page.screenshot({ path: process.env.SCREENSHOTS + "/plan.png" });
    await page.locator("#work > summary").click();
    await page.locator("details.steps > summary").first().click();
    await page.locator("details.step > summary").first().click();
    await page.locator(".step-body pre").first().waitFor();
    const draft = page.locator("#draft");
    assert.equal(await send.isDisabled(), true);
    await draft.press("ArrowUp");
    const original = await draft.inputValue();
    assert.match(original, /webhook signature test/);
    await draft.press("ArrowDown");
    assert.equal(await draft.inputValue(), "");
    await draft.fill("Mobile fixture");
    await page.reload();
    await page.waitForSelector("#feed article");
    assert.equal(await draft.inputValue(), "Mobile fixture");
    await send.click();
    await page.getByText("Not confirmed: Mobile fixture").waitFor();
    await live();
    await page.getByRole("button", { name: "Retry", exact: true }).click();
    await page.waitForFunction(() => !document.querySelector("#draft").value);
    await page.evaluate(() => window.dispatchEvent(new Event("online")));
    await live();
    assert.equal(await draft.inputValue(), "");
    await page.click("#more");
    await page.getByText("Snooze", { exact: true }).waitFor();
    for (const forbidden of ["Terminal", "Files", "Rewind files"])
      assert.equal(
        await page
          .locator("dialog")
          .getByText(forbidden, { exact: true })
          .count(),
        0,
      );
    await page.locator("dialog [aria-label=Close]").click();
    assert.equal(
      await page.evaluate(() => document.documentElement.scrollWidth),
      390,
    );
    await page.goBack();
    await page.waitForFunction(
      () => !document.querySelector("main").classList.contains("reading"),
    );
    await page.click("#new");
    await page.waitForSelector("dialog select option", { state: "attached" });
    await page.locator("dialog [aria-label=Close]").click();
    await page.setViewportSize({ width: 1024, height: 820 });
    await session.click();
    await page
      .locator("#feed")
      .getByText("Mobile fixture", { exact: true })
      .first()
      .waitFor();
    await draft.fill("Unsent draft");
    await draft.evaluate((input) => input.setSelectionRange(0, 0));
    await draft.press("ArrowUp");
    assert.equal(await draft.inputValue(), "Mobile fixture");
    await draft.press("ArrowUp");
    assert.equal(await draft.inputValue(), original);
    await draft.press("ArrowDown");
    assert.equal(await draft.inputValue(), "Mobile fixture");
    await draft.press("ArrowDown");
    assert.equal(await draft.inputValue(), "Unsent draft");
    await page.click("#new");
    await page.fill("dialog textarea", "Fresh mobile Session");
    await page.getByRole("button", { name: "Start", exact: true }).click();
    await page
      .locator("#feed")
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
