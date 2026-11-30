import { expect, test, type FrameLocator, type Page } from "@playwright/test";

/** What `examples/browser_test.rs` reports as `window.eguiWebviewTest`. */
interface AppState {
  /** The widget with egui's keyboard focus. */
  eguiFocus: "before" | "page" | "after" | "elsewhere";

  /**
   * The id of the page's focused element, `body` if no element has the focus, or an empty string
   * if the page doesn't have the focus. `null` until the page has loaded.
   */
  pageFocus: string | null;

  /** The messages that the page posted to the app. */
  messages: string[];

  /** The text that egui got as text events. */
  eguiText: string;
}

/** The app's window, with the state that the app reports. */
interface AppWindow {
  eguiWebviewTest?: AppState;
}

/** A point of the canvas where egui shows nothing. */
const EMPTY_CANVAS = { x: 600, y: 500 };

/** Waits until the app reports a state that has the fields of `expected`. */
async function expectState(page: Page, expected: Partial<AppState>): Promise<void> {
  await expect
    .poll(() => page.evaluate(() => (window as unknown as AppWindow).eguiWebviewTest))
    .toMatchObject(expected);
}

/** Opens the app, waits for its page to load, and returns the page's frame. */
async function openApp(page: Page): Promise<FrameLocator> {
  await page.goto("/");
  await expectState(page, { eguiFocus: "elsewhere", pageFocus: "" });
  return page.frameLocator("iframe");
}

test("Tab and Shift-Tab move the focus through egui and the page", async ({ page }) => {
  await openApp(page);
  await page.mouse.click(EMPTY_CANVAS.x, EMPTY_CANVAS.y);

  const before: Partial<AppState> = { eguiFocus: "before", pageFocus: "" };
  const elements: Partial<AppState>[] = ["a", "b", "send"].map((id) => ({
    eguiFocus: "page",
    pageFocus: id,
  }));
  const after: Partial<AppState> = { eguiFocus: "after", pageFocus: "" };

  // Until the page has had the focus once, it can't take the focus by script. So the first Tab
  // into it only moves the focus next to it, and the second Tab moves it to the first element.
  const nextToPage: Partial<AppState> = { eguiFocus: "page", pageFocus: "" };

  for (const expected of [before, nextToPage, ...elements, after]) {
    await page.keyboard.press("Tab");
    await expectState(page, expected);
  }
  for (const expected of [...elements.toReversed(), before]) {
    await page.keyboard.press("Shift+Tab");
    await expectState(page, expected);
  }
});

test("a click moves the focus to the page, and a click on egui takes it back", async ({ page }) => {
  const frame = await openApp(page);

  await frame.locator("#b").click();
  await expectState(page, { eguiFocus: "page", pageFocus: "b" });

  await page.mouse.click(EMPTY_CANVAS.x, EMPTY_CANVAS.y);
  await expectState(page, { eguiFocus: "elsewhere", pageFocus: "" });
});

test("the app gets the messages that the page posts", async ({ page }) => {
  const frame = await openApp(page);

  await frame.locator("#send").click();

  await expectState(page, { messages: ["clicked"] });
});

test("text typed in the page stays in the page", async ({ page }) => {
  const frame = await openApp(page);
  await frame.locator("#a").click();
  await expectState(page, { pageFocus: "a" });

  await page.keyboard.type("hi");

  await expect(frame.locator("#a")).toHaveValue("hi");
  await expectState(page, { eguiText: "" });
});
