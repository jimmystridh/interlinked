// Terminal, files and Git of the phone web app, against a host that owns real shells.
const { chromium } = require(process.env.PLAYWRIGHT_MODULE || "playwright");
const assert = require("node:assert/strict");

const shots = process.env.SCREENSHOTS;

async function run() {
  const browser = await chromium.launch({
    channel: process.env.CHROME_CHANNEL || "chrome",
  });
  try {
    const context = await browser.newContext({
      viewport: { width: 390, height: 844 },
      deviceScaleFactor: 2,
      isMobile: true,
      hasTouch: true,
      colorScheme: "dark",
    });
    const page = await context.newPage();
    page.setDefaultTimeout(10000);
    const errors = [];
    page.on("pageerror", (error) => errors.push(error.message));
    const shot = async (name) => {
      if (shots) await page.screenshot({ path: `${shots}/${name}.png` });
    };
    const screen = () =>
      page.evaluate(() => {
        const rows = document.querySelector("#terminal-screen .xterm-rows");
        return rows
          ? [...rows.children].map((row) => row.textContent).join("\n")
          : "";
      });
    const shows = async (pattern) => {
      for (let i = 0; i < 100; i++) {
        if (pattern.test(await screen())) return;
        await page.waitForTimeout(100);
      }
      assert.match(await screen(), pattern);
    };

    await page.goto(process.env.PAIRING);
    await page.fill("#name", "iPhone");
    await page.click("#join button");
    await page
      .locator(".session")
      .filter({ hasText: "Fix flaky webhook" })
      .locator("button")
      .click();
    await page.click("#open-terminal");
    await page.waitForSelector("#terminal-screen .xterm-rows");
    await page.waitForFunction(
      () => !document.querySelector("#terminal-status").textContent,
    );

    await page.keyboard.type(
      "printf '\\033[32mgreen\\033[0m %s\\n' $((40 + 2)); stty size\n",
    );
    await shows(/green 42/);
    const [, rows, cols] = (await screen()).match(/^(\d+) (\d+)\s*$/m);
    assert(Number(cols) > 40 && Number(cols) < 80, "fits a phone: " + cols);
    assert(Number(rows) > 24, "uses the height: " + rows);
    await page.keyboard.type("cat\n");
    await page.locator("[data-key=Ctrl]").tap();
    assert.equal(
      await page.getAttribute("[data-key=Ctrl]", "aria-pressed"),
      "true",
    );
    await page.keyboard.type("c");
    await page.keyboard.type("echo back\n");
    await shows(/^back/m);
    await page.locator("[data-key='↑']").tap();
    await page.keyboard.press("Enter");
    await shows(/^back[^]*^back/m);
    await shot("terminal");

    await page.evaluate(() => window.dispatchEvent(new Event("online")));
    await page.waitForFunction(() =>
      document.querySelector("#connection").classList.contains("live"),
    );
    await shows(/green 42/);
    await page.keyboard.type("echo still $((1 + 1))\n");
    await shows(/still 2/);

    await page.setViewportSize({ width: 390, height: 480 });
    await page.keyboard.type("stty size\n");
    await page.waitForTimeout(400);
    await page.keyboard.type("clear; stty size\n");
    await shows(new RegExp(`^(?!${rows} )\\d+ ${cols}`, "m"));
    await shot("terminal-keyboard");
    await page.setViewportSize({ width: 390, height: 844 });
    await page.click("#terminal-more");
    await shot("terminal-menu");
    await page.getByText("Select and copy text").click();
    await page.locator(".selectable").filter({ hasText: cols }).waitFor();
    await page.locator("dialog [aria-label=Close]").click();
    await page.goBack();
    await page.waitForSelector("#terminal", { state: "hidden" });

    await page.click("#more");
    await page.getByText("Files", { exact: true }).click();
    await page.getByText("notes.md").click();
    await page.locator(".editor").fill("first draft\nfrom the phone\n");
    await shot("editor");
    await page.getByRole("button", { name: "Save" }).click();
    await page.locator("#toast").filter({ hasText: "Saved" }).waitFor();
    await page.locator("dialog [aria-label=Close]").click();
    await page.click("#more");
    await page.getByText("Changes and Git").click();
    await page.getByRole("button", { name: "Commit 1 file" }).waitFor();
    await shot("changes");
    await page.getByText("notes.md").click();
    await page
      .locator(".line.add")
      .filter({ hasText: "from the phone" })
      .waitFor();
    await shot("diff");
    assert.deepEqual(errors, []);
  } finally {
    await browser.close();
  }
}
run().catch((error) => {
  console.error(error);
  process.exitCode = 1;
});
