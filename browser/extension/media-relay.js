// Passes media-main.js's camera/mic reports to background.js. A page could fake
// one, but only to make its own tab look like it is using the camera.
addEventListener("message", (e) => {
  if (e.source !== window || !e.data || e.data.__alfredMedia !== true) return;
  chrome.runtime.sendMessage({ media: { cam: !!e.data.cam, mic: !!e.data.mic } }).catch(() => {});
});
