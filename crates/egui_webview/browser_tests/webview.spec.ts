import { expect, test as base, type FrameLocator, type Locator, type Page } from "@playwright/test";

/** What `examples/browser_test.rs` reports as `window.eguiWebviewTest`. */
interface AppState {
  /** The widget with egui's keyboard focus. */
  eguiFocus: "before" | "page" | "after" | "elsewhere";

  /** The messages that the page posted to the app. */
  messages: string[];

  /** The text that egui got as text events. */
  eguiText: string;
}

declare global {
  interface Window {
    eguiWebviewTest?: AppState;
  }
}

/** A point of the canvas where egui shows nothing. */
const EMPTY_CANVAS = { x: 600, y: 500 };

/** Waits until the app reports a state that has the fields of `expected`. */
async function expectState(page: Page, expected: Partial<AppState>): Promise<void> {
  await expect
    .poll(() => page.evaluate(() => window.eguiWebviewTest))
    .toMatchObject(expected);
}

const test = base.extend<{ frame: FrameLocator }>({
  frame: async ({ page }, use) => {
    const errors: Error[] = [];
    page.on("pageerror", (err) => errors.push(err));
    page.on("console", (msg) => {
      if (msg.type() === "warning" || msg.type() === "error") {
        console.log(`[browser ${msg.type()}] ${msg.text()}`);
      }
    });

    // Evaluating a locator inside the iframe can grant it user activation before the first Tab.
    const [frame] = await Promise.all([
      page.waitForEvent("framenavigated", (frame) => frame.url() === "about:srcdoc"),
      page.goto("/"),
    ]);
    await frame.waitForLoadState();
    await expectState(page, { eguiFocus: "elsewhere" });
    await use(page.frameLocator("iframe"));

    expect(errors).toEqual([]);
  },
});

test("Tab and Shift-Tab move the focus through egui and the page", async ({ page, frame }) => {
  await page.mouse.click(EMPTY_CANVAS.x, EMPTY_CANVAS.y);

  const elements = ["#a", "#b", "#send"].map((selector) => frame.locator(selector));
  async function tabToElement(key: "Tab" | "Shift+Tab", element: Locator) {
    await page.keyboard.press(key);
    await expect(element).toBeFocused();
    await expectState(page, { eguiFocus: "page" });
  }

  await page.keyboard.press("Tab");
  await expectState(page, { eguiFocus: "before" });

  // On first entry the focus parks just outside the iframe for one Tab.
  await page.keyboard.press("Tab");
  await expectState(page, { eguiFocus: "page" });
  await expect(frame.owner()).not.toBeFocused();

  for (const element of elements) {
    await tabToElement("Tab", element);
  }
  await page.keyboard.press("Tab");
  await expectState(page, { eguiFocus: "after" });
  await expect(frame.owner()).not.toBeFocused();

  for (const element of elements.toReversed()) {
    await tabToElement("Shift+Tab", element);
  }
  await page.keyboard.press("Shift+Tab");
  await expectState(page, { eguiFocus: "before" });
  await expect(frame.owner()).not.toBeFocused();

  await tabToElement("Tab", elements[0]);
});

test("clicking the iframe and the canvas transfers focus", async ({ page, frame }) => {
  await frame.locator("#b").click();
  await expect(frame.locator("#b")).toBeFocused();
  await expectState(page, { eguiFocus: "page" });

  await page.mouse.click(EMPTY_CANVAS.x, EMPTY_CANVAS.y);
  await expectState(page, { eguiFocus: "elsewhere" });
  await expect(frame.owner()).not.toBeFocused();
});

test("the app gets the messages that the page posts", async ({ page, frame }) => {
  await frame.locator("#send").click();

  await expectState(page, { messages: ["clicked"] });
});

test("a sandboxed page exchanges messages on its transferred port", async ({ frame }) => {
  const replies = await frame.locator("body").evaluate(async () => {
    const { port1, port2 } = new MessageChannel();
    const messages: string[] = [];
    return await new Promise<string[]>((resolve) => {
      port1.onmessage = ({ data }) => {
        messages.push(data);
        if (messages.length === 1) port1.postMessage("query");
        else {
          port1.close();
          resolve(messages);
        }
      };
      window.parent.postMessage("connect", "*", [port2]);
    });
  });
  expect(replies).toEqual(["connect", "query"]);
});

test("text typed in the page stays in the page", async ({ page, frame }) => {
  await frame.locator("#a").click();
  await expect(frame.locator("#a")).toBeFocused();
  await expectState(page, { eguiFocus: "page" });

  await page.keyboard.type("hi");

  await expect(frame.locator("#a")).toHaveValue("hi");
  // Moving focus back makes egui report a pass after both keystrokes.
  await page.mouse.click(EMPTY_CANVAS.x, EMPTY_CANVAS.y);
  await expectState(page, { eguiFocus: "elsewhere", eguiText: "" });
});
