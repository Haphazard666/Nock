// The popup: the last result in words, with an icon (never colour alone), and "Send now".

const WORDS = {
  "sent": [true, "Sent to Nock"],
  "nock-not-running": [true, "Nock isn't running: the key waits until Nock starts"],
  "not-connected": [false, "Nock is not connected: tray › Claude usage › Connect browser extension"],
  "signed-out": [false, "Not signed in to claude.ai"],
  "bad-key": [false, "Nock refused it: the cookie doesn't look like a session key"],
  "no-answer": [false, "Nock did not answer"],
};

function show(status, at) {
  const [ok, text] = WORDS[status] || [false, "No key sent yet"];
  document.getElementById("state").className = ok ? "ok" : "warn";
  document.getElementById("icon").textContent = ok ? "✓" : "!";
  document.getElementById("text").textContent = text;
  document.getElementById("when").textContent = at ? "Last try: " + new Date(at).toLocaleTimeString() : "";
}

chrome.storage.session.get(["status", "at"]).then(({ status, at }) => show(status, at));

document.getElementById("send").addEventListener("click", async () => {
  const b = document.getElementById("send");
  b.disabled = true;
  b.textContent = "Sending…";
  const r = await chrome.runtime.sendMessage({ cmd: "sendNow" });
  show(r && r.status, Date.now());
  b.disabled = false;
  b.textContent = "Send now";
});
