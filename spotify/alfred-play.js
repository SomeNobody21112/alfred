// Alfred's hand inside Spotify (a Spicetify extension).
// Linux Hands opens spotify:search:alfred-play:<kind>[.shuffle]:<what>, kind one of
// song, album, artist, playlist (the user's own first), liked. This searches with the
// signed-in account (Free works) and plays the best match. If anything fails,
// the ordinary search page for <what> is left on screen to tap.
(function alfredPlay() {
  const S = globalThis.Spicetify;
  if (!S?.Platform?.History || !S.Player?.playUri || !S.GraphQL?.Definitions) {
    setTimeout(alfredPlay, 300);
    return;
  }
  const PREFIX = "/search/alfred-play:";
  let busy = "";

  async function handle(loc) {
    const path = decodeURIComponent(loc?.pathname ?? "");
    if (!path.startsWith(PREFIX)) return;
    // Linux Hands sends spaces as "+": Spotify cuts a search URI at its first space.
    const raw = path.slice(PREFIX.length).split("/")[0].replace(/\+/g, " ");
    // Older Linux Hands sent just the song; a known kind before the first ":" is new.
    const m = raw.match(/^(song|album|artist|playlist|liked)(\.shuffle)?:(.*)$/);
    const [kind, shuffle, song] = m ? [m[1], !!m[2], m[3].trim()] : ["song", false, raw.trim()];
    if ((!song && kind !== "liked") || busy === raw) return; // one navigation can fire twice
    busy = raw;
    setTimeout(() => (busy = ""), 15000);
    // On a cold start the search API and player come up a few seconds after the page.
    for (let attempt = 1; ; attempt++) {
      try {
        await play(kind, song, shuffle);
        S.Platform.History.replace("/search/" + encodeURIComponent(song || "Liked Songs"));
        return;
      } catch (e) {
        globalThis.alfredPlayLastError = `${song}: attempt ${attempt}: ${e}`;
        if (attempt >= 8) {
          console.warn("[alfred-play]", globalThis.alfredPlayLastError);
          S.Platform.History.replace("/search/" + encodeURIComponent(song || "Liked Songs"));
          S.showNotification?.(`Alfred couldn't start "${song || "Liked Songs"}"; tap it below.`);
          return;
        }
        await new Promise(r => setTimeout(r, 1000));
      }
    }
  }

  const norm = t => t.toLowerCase().replace(/\b(my|the|playlist)\b/g, " ").replace(/[^\p{L}\p{N}]+/gu, " ").trim();

  // The user's own saved playlists (folders flattened): "my gym playlist" means theirs.
  async function ownPlaylist(name) {
    const flat = items => items.flatMap(x => (x.type === "folder" ? flat(x.items ?? []) : x.type === "playlist" ? [x] : []));
    const lists = flat((await S.Platform.RootlistAPI.getContents()).items ?? []);
    const want = norm(name);
    return (lists.find(p => norm(p.name) === want) ??
            lists.find(p => norm(p.name).includes(want)))?.uri;
  }

  async function play(kind, what, shuffle) {
    const P = S.Platform.PlayerAPI;
    let uri;
    if (kind === "liked") uri = `spotify:user:${S.Platform.username}:collection`;
    else if (kind === "playlist") uri = (await ownPlaylist(what)) ?? (await search(what, "Playlist"));
    else if (kind === "album") uri = await search(what, "Album");
    else if (kind === "artist") uri = await search(what, "Artist");
    else uri = await search(what, "Track");
    if (!uri) throw new Error(`no ${kind} found`);
    if (kind !== "song") await P.setShuffle(shuffle); // else the last shuffle picks the first track
    // From the top: Spotify otherwise resumes an album or playlist where it was left.
    await S.Player.playUri(uri, {}, kind === "song" ? {} : { skipTo: { index: 0 } });
    if (kind === "song") return;
    // Starting a new context resets shuffle, so set it after; then skip the
    // in-order first track so a shuffle really starts somewhere random.
    await new Promise(r => setTimeout(r, 1200));
    await P.setShuffle(shuffle);
    if (shuffle) await P.skipToNext();
  }

  async function search(what, type) {
    // Spotify renames these between versions; 1.3.8 has only the quick-search one.
    const D = S.GraphQL.Definitions;
    const def = D.searchModalResults ?? D.searchTracks ?? D.searchDesktop;
    const res = await S.GraphQL.Request(def, {
      searchTerm: what, offset: 0, limit: 5, numberOfTopResults: 5,
      includeAudiobooks: false, includePreReleases: false, includeLocalConcertsField: false,
      includeAuthors: false, includeEpisodeContentRatingsV2: false,
    });
    const v2 = res?.data?.searchV2;
    const top = v2?.topResultsV2?.itemsV2?.map(i => i.item?.data).find(d => d?.__typename === type);
    return top?.uri ?? (type === "Track" ? v2?.tracksV2?.items?.[0]?.item?.data?.uri : undefined);
  }

  S.Platform.History.listen(handle);
  handle(S.Platform.History.location);
})();
