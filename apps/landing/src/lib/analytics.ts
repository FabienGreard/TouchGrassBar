const posthogKey = "phc_ocvsy75kVuyKwh8rstDHb2Tzw6WwRN75H85MrJuzf27D";
const posthogHost = "https://eu.i.posthog.com";
let installed = false;

async function loadAnalytics() {
  const { default: posthog } = await import("posthog-js/dist/module");
  posthog.init(posthogKey, {
    api_host: posthogHost,
    autocapture: false,
    capture_exceptions: false,
    capture_pageleave: true,
    capture_pageview: false,
    // PostHog drops these events unless Web analytics > Cookieless tracking is on.
    cookieless_mode: "always",
    disable_session_recording: true,
    person_profiles: "never",
  });
  posthog.capture(
    "$pageview",
    { page_type: document.body.dataset.page || "landing" },
    { send_instantly: true },
  );
  return posthog;
}

function analyticsTarget(target: EventTarget | null) {
  return target instanceof Element ? target.closest<HTMLElement>("[data-analytics-event]") : null;
}

function installAnalytics() {
  if (!posthogKey || installed) return;
  installed = true;

  const analytics = loadAnalytics().catch(() => undefined);
  document.addEventListener("click", (event) => {
    const target = analyticsTarget(event.target);
    if (!target) return;

    const analyticsEvent = target.dataset.analyticsEvent;
    if (analyticsEvent !== "download clicked" && analyticsEvent !== "outbound link clicked") return;

    const destination = target instanceof HTMLAnchorElement ? target.href : undefined;
    const placement = target.dataset.analyticsPlacement || "unknown";
    void analytics.then((posthog) => {
      posthog?.capture(analyticsEvent, { ...(destination ? { destination } : {}), placement });
    });
  });
}

export { installAnalytics };
