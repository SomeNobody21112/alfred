// Alfred's hand inside Spotify (a Spicetify extension).
// Linux Hands opens spotify:search:alfred-play:<song>; this searches with the
// signed-in account (Free works) and plays the top track. If anything fails,
// the ordinary search page for <song> is left on screen to tap.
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
    const song = path.slice(PREFIX.length).split("/")[0].replace(/\+/g, " ").trim();
    if (!song || busy === song) return; // one navigation can fire twice
    busy = song;
    setTimeout(() => (busy = ""), 15000);
    // On a cold start the search API and player come up a few seconds after the page.
    for (let attempt = 1; ; attempt++) {
      try {
        await playTop(song);
        S.Platform.History.replace("/search/" + encodeURIComponent(song));
        return;
      } catch (e) {
        globalThis.alfredPlayLastError = `${song}: attempt ${attempt}: ${e}`;
        if (attempt >= 8) {
          console.warn("[alfred-play]", globalThis.alfredPlayLastError);
          S.Platform.History.replace("/search/" + encodeURIComponent(song));
          S.showNotification?.(`Alfred couldn't start "${song}"; tap it below.`);
          return;
        }
        await new Promise(r => setTimeout(r, 1000));
      }
    }
  }

  async function playTop(song) {
    // Spotify renames these between versions; 1.3.8 has only the quick-search one.
    const D = S.GraphQL.Definitions;
    const def = D.searchModalResults ?? D.searchTracks ?? D.searchDesktop;
    const res = await S.GraphQL.Request(def, {
      searchTerm: song, offset: 0, limit: 5, numberOfTopResults: 5,
      includeAudiobooks: false, includePreReleases: false, includeLocalConcertsField: false,
      includeAuthors: false, includeEpisodeContentRatingsV2: false,
    });
    const v2 = res?.data?.searchV2;
    const top = v2?.topResultsV2?.itemsV2?.map(i => i.item?.data).find(d => d?.__typename === "Track");
    const uri = top?.uri ?? v2?.tracksV2?.items?.[0]?.item?.data?.uri;
    if (!uri) throw new Error("no track found");
    await S.Player.playUri(uri);
  }

  S.Platform.History.listen(handle);
  handle(S.Platform.History.location);
})();
