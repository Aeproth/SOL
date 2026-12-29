// SOL Content Extractor — Clean DOM text, user selection & JSON-LD structured metadata (#669, #672)
chrome.runtime.onMessage.addListener((msg, _, sendResponse) => {
  if (msg.cmd === "extract_context") {
    const selection = (window.getSelection() || "").toString().trim();
    const text = (document.body?.innerText || "").replace(/\s+/g, " ").trim();
    const jsonLd = [];
    document.querySelectorAll('script[type="application/ld+json"]').forEach((el) => {
      try {
        jsonLd.push(JSON.parse(el.textContent || "{}"));
      } catch (_) {}
    });
    sendResponse({ text, selection, json_ld: jsonLd });
  }
  return true;
});
