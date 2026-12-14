// Nock key capture: hands claude.ai's sessionKey cookie to Nock through native messaging.
//
// Rules: the key is never logged, never put in chrome.storage and never sent anywhere but
// the native host "one.haphazard.nock". Only a SHA-256 of the last key sent is kept, in
// chrome.storage.local, so the same key is not sent twice, not even after a browser restart.
// "Send now" still sends it.

const HOST = "one.haphazard.nock";
const URL = "https://claude.ai/";
const NAME = "sessionKey";

async function sha256(text) {
  const d = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return [...new Uint8Array(d)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

// The last result, in words the popup shows. Never holds the key.
async function setStatus(status) {
  await chrome.storage.session.set({ status, at: Date.now() });
  return status;
}

function nativeSend(sessionKey) {
  return new Promise((resolve) => {
    chrome.runtime.sendNativeMessage(HOST, { sessionKey }, (reply) => {
      const err = chrome.runtime.lastError;
      if (err) {
        const m = String(err.message || "");
        resolve(/not found|forbidden/i.test(m) ? "not-connected" : "no-answer");
      } else {
        resolve(reply && typeof reply.status === "string" ? reply.status : "no-answer");
      }
    });
  });
}

// Send the key when it changed since the last send (or always, for "Send now").
async function sendKey(value, force) {
  if (!value) return setStatus("signed-out");
  const h = await sha256(value);
  const { lastHash } = await chrome.storage.local.get("lastHash");
  if (!force && h === lastHash) {
    // after a browser restart the session status is empty: this key was sent before
    const { status } = await chrome.storage.session.get("status");
    return status || setStatus("sent");
  }
  const status = await nativeSend(value);
  if (status === "sent" || status === "nock-not-running") {
    await chrome.storage.local.set({ lastHash: h });
  }
  return setStatus(status);
}

async function readAndSend(force) {
  const c = await chrome.cookies.get({ url: URL, name: NAME });
  return sendKey(c ? c.value : "", force);
}

chrome.runtime.onInstalled.addListener(() => { readAndSend(false); });
chrome.runtime.onStartup.addListener(() => { readAndSend(false); });

chrome.cookies.onChanged.addListener(({ removed, cookie }) => {
  if (removed || cookie.name !== NAME) return;
  const domain = cookie.domain.replace(/^\./, "");
  if (domain !== "claude.ai") return;
  sendKey(cookie.value, false);
});

// The popup's "Send now".
chrome.runtime.onMessage.addListener((msg, sender, reply) => {
  if (sender.id !== chrome.runtime.id || !msg || msg.cmd !== "sendNow") return false;
  readAndSend(true).then((status) => reply({ status }));
  return true;
});
