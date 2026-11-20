// Runs in the page itself: notes when it holds the camera or microphone, since
// no extension API says which tab is using them.
(() => {
  const md = navigator.mediaDevices;
  if (!md || !md.getUserMedia) return;
  const live = new Set();
  const report = () => {
    let cam = false, mic = false;
    for (const t of live) {
      if (t.readyState !== "live") { live.delete(t); continue; }
      if (t.kind === "video") cam = true; else mic = true;
    }
    window.postMessage({ __alfredMedia: true, cam, mic }, "*");
  };
  const getUserMedia = md.getUserMedia.bind(md);
  md.getUserMedia = async (constraints) => {
    const stream = await getUserMedia(constraints);
    for (const t of stream.getTracks()) {
      live.add(t);
      t.addEventListener("ended", report);
      const stop = t.stop.bind(t); // stop() fires no "ended" event
      t.stop = () => { stop(); report(); };
    }
    report();
    return stream;
  };
})();
