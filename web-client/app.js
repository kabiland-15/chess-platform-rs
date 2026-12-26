/*
 * Reference web board.
 *
 * This file contains NO chess rules and NO engine logic. Everything it knows about chess comes from the JSON the
 * server returns from /api/v1. It never moves a piece on its own: it sends the move, waits for the server's answer
 * and draws what came back. If the API is down, it says so and stays read-only.
 *
 * The only chess-flavoured data in here is presentation: piece glyphs, the order of the tray, and the standard
 * starting layout used by the "Start position" button of the setup editor (sent to the server as a setup).
 *
 * Playing a friend works the same way: the match arrives over a WebSocket as the same kind of object a game is, and
 * every move, resignation and draw offer is sent to the server, which owns the clocks and the rules. The clocks drawn
 * here only count the server's last figure down between messages.
 */
(function () {
  'use strict';

  const API = '/api/v1';
  const FILES = 'abcdefgh';
  const SVG_NS = 'http://www.w3.org/2000/svg';
  // How long a piece takes to cross the board, and a little longer for the computer's reply so it can be followed. The
  // player chooses in "Look" and the choice is remembered. A system that asks for reduced motion gets none at all.
  const SPEEDS = { slow: [480, 950], normal: [340, 700], fast: [220, 480] };
  const PREFERS_REDUCED = !!(window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches);
  const pref = (key, fallback, allowed) => {
    try { const v = localStorage.getItem(key); return allowed.includes(v) ? v : fallback; } catch (e) { return fallback; }
  };
  const savePref = (key, value) => { try { localStorage.setItem(key, value); } catch (e) { /* storage may be blocked */ } };

  // What Settings offers comes from the server (GET /settings/options); the page only knows the defaults it shows until
  // that answer arrives. The colours and shapes of every choice live in style.css and index.html under the same name.
  const TABS = ['home', 'friends', 'puzzles', 'lessons', 'coach', 'settings'];
  /** Tabs that are whole pages of their own and do not own the board. */
  const PAGE_TABS = ['coach', 'settings'];
  const DEFAULTS = {
    board: { theme: 'classic', room: 'club' },
    pieces: { set: 'modern', size: 'regular', tilt: true, shadow: true },
    onBoard: { coordinates: true, legalMoves: true, lastMove: true, scoreBar: true, checkGlow: true, confirmResign: true, autoQueen: false },
    movement: { speed: 'normal', paceReply: true, clickToMove: true, dragToMove: true }
  };
  const clone = (o) => JSON.parse(JSON.stringify(o));
  let settings = clone(DEFAULTS);   // what is in force now; see "Settings" below
  // Which drawing in index.html each piece design uses (the server's options say the same; this is for before they arrive).
  const SPRITES = { modern: 'mo', classic: 'cl', gilded: 'gd', diagram: 'dg', neon: 'ne' };

  // The opponents. All of them are Stockfish; what differs is how hard it is held back (its skill level, 0 to 20).
  const BOTS = [
    { name: 'Robin', face: '♟', level: 1, how: 'Just learning the moves' },
    { name: 'Cleo', face: '♞', level: 4, how: 'Plays for fun' },
    { name: 'Carl', face: '♝', level: 8, how: 'A steady club player' },
    { name: 'Tess', face: '♜', level: 12, how: 'Sharp, sees tactics' },
    { name: 'Magnus Jr.', face: '♛', level: 16, how: 'Strong and patient' },
    { name: 'Stockfish', face: '♚', level: 20, how: 'Full strength' }
  ];
  const TRAY_ORDER = ['k', 'q', 'r', 'b', 'n', 'p'];
  const START_PLACEMENT = 'rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR';
  const RESULT_REASON = {
    CHECKMATE: 'by checkmate',
    RESIGNATION: 'by resignation',
    STALEMATE: 'by stalemate',
    INSUFFICIENT_MATERIAL: 'by insufficient material',
    SEVENTY_FIVE_MOVE_RULE: 'by the seventy-five-move rule',
    TIMEOUT: 'on time',
    AGREEMENT: 'by agreement',
    ABANDONMENT: 'because the opponent left'
  };

  const $ = (id) => document.getElementById(id);
  const el = {
    board: $('board'), tray: $('tray'), trayWhite: $('tray-white'), trayBlack: $('tray-black'),
    evalbar: $('evalbar'), evalBlack: $('eval-black'), evalLabel: $('eval-label'),
    status: $('status'), notice: $('notice'), banner: $('banner'),
    pillApi: $('pill-api'), pillEngine: $('pill-engine'),
    btnNewPlay: $('btn-new-play'), btnNewSandbox: $('btn-new-sandbox'), btnFlip: $('btn-flip'),
    btnUndo: $('btn-undo'), btnAnalyse: $('btn-analyse'), btnEngineMove: $('btn-engine-move'), btnResign: $('btn-resign'),
    boxPlay: $('box-play'), boxSandbox: $('box-sandbox'), editor: $('editor'),
    side: $('side'), skill: $('skill'), skillOut: $('skill-out'), skillHint: $('skill-hint'),
    edSide: $('ed-side'), edEp: $('ed-ep'), cWK: $('c-wk'), cWQ: $('c-wq'), cBK: $('c-bk'), cBQ: $('c-bq'),
    btnClear: $('btn-clear'), btnStartPos: $('btn-start-pos'),
    depth: $('depth'), lines: $('lines'), reasons: $('reasons'), lastEval: $('last-eval'), linesOut: $('lines-out'),
    account: $('account'), history: $('history'), historyEmpty: $('history-empty'), fen: $('fen'), promotion: $('promotion'),
    btnStart: $('btn-start'), btnPrev: $('btn-prev'), btnNext: $('btn-next'), reviewStatus: $('review-status'),
    bots: $('bots'), btnOpponents: $('btn-opponents'),
    tabs: $('tabs'), pageSettings: $('page-settings'), dotFriends: $('dot-friends'), countPuzzles: $('count-puzzles'),
    setRoom: $('set-room'), setBoard: $('set-board'), setPieces: $('set-pieces'), preview: $('look-preview'),
    setPiecesMore: $('set-pieces-more'), setMovement: $('set-movement'), setOnBoard: $('set-onboard'), settingsStatus: $('settings-status'),
    aboutEngine: $('about-engine'), aboutStore: $('about-store'), btnResetLook: $('btn-reset-look'),
    boxFriend: $('box-friend'), friendNew: $('friend-new'), friendLive: $('friend-live'), friendHint: $('friend-hint'),
    friendInfo: $('friend-info'), tc: $('tc'), fcolor: $('fcolor'), btnInvite: $('btn-invite'),
    invite: $('invite'), inviteLink: $('invite-link'), btnCopy: $('btn-copy'), drawOffer: $('draw-offer'),
    btnDrawAccept: $('btn-draw-accept'), btnDrawDecline: $('btn-draw-decline'),
    btnMResign: $('btn-m-resign'), btnMDraw: $('btn-m-draw'), btnMAbort: $('btn-m-abort'), btnMClaim: $('btn-m-claim'),
    btnMAnalyse: $('btn-m-analyse'), btnMLeave: $('btn-m-leave'),
    boxPuzzles: $('box-puzzles'), puzzleStatus: $('puzzle-status'), btnPuzzle: $('btn-puzzle'), puzzleLive: $('puzzle-live'),
    puzzleKind: $('puzzle-kind'), puzzleWhere: $('puzzle-where'), puzzleText: $('puzzle-text'), puzzleHint: $('puzzle-hint'),
    btnPuzzleGiveUp: $('btn-puzzle-giveup'), btnPuzzleClose: $('btn-puzzle-close'),
    bar: { top: $('bar-top'), bottom: $('bar-bottom') },
    pname: { top: $('name-top'), bottom: $('name-bottom') },
    dot: { top: $('dot-top'), bottom: $('dot-bottom') },
    clock: { top: $('clock-top'), bottom: $('clock-bottom') }
  };

  const state = {
    game: null,        // the last GameView the server sent. The only source of what is drawn.
    view: null,        // null: showing the current position. A number k: showing the position after k moves (UI only).
    flipped: false,
    selected: null,    // square the user selected (UI state only)
    busy: null,        // text while a request is in flight, else null
    apiUp: null,       // null until the first answer
    account: null,     // what /me said: how people sign in here, and whether this person is signed in
    engine: null,      // last /health engine object
    notice: null,
    pending: null,     // a move just made, drawn at once while the server checks it: {from, to, promo}
    pendingSince: 0,   // when (performance.now) it was sent
    noSlide: null,     // a square whose piece the player just dropped there: it appears, it does not slide
    stepping: false,   // showing the player's move before the computer's reply
    animMs: 0,         // how long the next slide takes (0: the usual time for the chosen speed)
    tab: pref('chess.tab', 'home', TABS),
    section: 'home',   // which of Home, Friends, Puzzles owns the board (Settings has none, so it keeps the last one)
    stash: {},         // what each section was showing when you left it: {game, view, flipped, hint}
    lessons: null,     // the analysed games the Lessons tab lists
    lessonsError: null,
    lesson: null,      // the lesson on screen: {data, index, tried}
    database: null,    // last /health database object
    evalKept: null,    // the last score the bar showed, and for which game, so it can hold it while the next one is worked out
    flights: [],       // slides still in the air, so a redraw does not cut them short
    coach: null,       // what the Coach tab last loaded: {overview, error, all, detail}
    puzzles: null,     // what /puzzles/status said: how many are waiting, and when the next ones come
    hint: null,        // a square to point at in a puzzle (UI only)
    socketUp: false,   // is the WebSocket of the match open?
    matchAt: 0         // when (performance.now) the last match message arrived, for counting the clocks down
  };

  // ---------------------------------------------------------------- HTTP

  class ApiError extends Error {
    constructor(status, message, body) {
      super(message);
      this.status = status;
      this.body = body;
    }
  }

  // ---------------------------------------------------------------- signing in
  //
  // Sign-in is the account service's job, not this page's. This page keeps the token it is given and sends it. With
  // sign-in off, /me says so and none of this shows. The development sign-in is a stand-in for the real one.
  //
  // With the IAM service (/me says authentication IAM) the page does the real thing, Authorization Code + PKCE: it sends the
  // browser to the IAM service, gets a code back, trades it for an access token and a refresh token, renews the access token
  // before it runs out, and gives the refresh token up when the person signs out. The addresses come from /me (`iam`).

  const TOKEN_KEY = 'chess.token';           // the access token: what every API call sends
  const REFRESH_KEY = 'chess.refreshToken';  // works once, and is replaced by the next one on every refresh
  const ID_TOKEN_KEY = 'chess.idToken';      // only kept to tell the IAM service who is signing out
  const EXPIRES_KEY = 'chess.tokenExpires';  // when the access token runs out (ms since the epoch)
  const PKCE_KEY = 'chess.pkce';             // sessionStorage: what the trip to the IAM service must bring back

  const readKey = (key) => { try { return localStorage.getItem(key); } catch (e) { return null; } };
  const writeKey = (key, value) => { try { localStorage.setItem(key, value); } catch (e) { /* storage may be blocked */ } };
  const dropKey = (key) => { try { localStorage.removeItem(key); } catch (e) { /* storage may be blocked */ } };

  function getToken() { return readKey(TOKEN_KEY); }
  function setToken(token) { writeKey(TOKEN_KEY, token); }
  function clearToken() { dropKey(TOKEN_KEY); }
  const getRefreshToken = () => readKey(REFRESH_KEY);
  const getExpiry = () => Number(readKey(EXPIRES_KEY)) || 0;

  /** Forgets everything this page holds from the IAM service. */
  function forgetTokens() {
    [TOKEN_KEY, REFRESH_KEY, ID_TOKEN_KEY, EXPIRES_KEY].forEach(dropKey);
    clearTimeout(refreshTimer);
  }

  /** True when games need a person and nobody is signed in yet. */
  const needsSignIn = () => !!state.account && state.account.authentication !== 'OFF' && !state.account.signedIn;

  async function loadAccount() {
    try {
      state.account = await api.me();
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) {
        // The token we hold is no good (it ran out, or came from another server). Forget it and ask again without it.
        clearToken();
        try { state.account = await api.me(); } catch (again) { state.account = null; }
        // `stale` lets a quiet refresh (below) take this message away again when it works.
        state.notice = {
          message: 'Your sign-in is no longer valid. Please sign in again.',
          reasons: iamOf() ? [e.message] : [],
          stale: true
        };
      } else if (e instanceof ApiError && e.status === 503) {
        // The sign-in service cannot be reached, so the token could not be checked. That says nothing against the token:
        // keep it, and ask again without it so the page can still show how to sign in.
        try { state.account = await api.me(true); } catch (again) { state.account = null; }
        state.notice = { message: e.message, reasons: [] };
      } else {
        state.account = null;
      }
    }
    syncSettings();    // a person has just been recognised: fetch what their account has saved
  }

  /** A call came back 401 in the middle of a game: the token ran out. The board stays, read-only. */
  function signInRanOut() {
    clearToken();
    if (state.account) state.account = Object.assign({}, state.account, { signedIn: false, subject: null, name: null });
    state.notice = { message: 'Your sign-in has run out. Please sign in again.', reasons: [] };
  }

  function signOut() {
    if (iamOf()) { iamSignOut(); return; }
    clearToken();
    try { localStorage.removeItem('chess.gameId'); } catch (e) { /* ignore */ }
    location.reload();
  }

  function devSignIn(name) {
    if (!/^[A-Za-z0-9._-]{1,64}$/.test(name)) {
      state.notice = { message: 'A name is 1 to 64 letters, digits, dots, dashes or underscores.', reasons: [] };
      render();
      return;
    }
    setToken('dev-' + name);
    location.reload();
  }

  // ---- Authorization Code + PKCE with the IAM service

  /** The IAM block of /me when sign-in is the real one, else null. */
  const iamOf = () => (state.account && state.account.authentication === 'IAM' && state.account.iam) || null;

  /** Where the IAM service sends the person back to. Registered with it, exactly, as one of the board's redirect addresses. */
  const iamRedirectUri = () => location.origin + location.pathname;

  /** `a=1&b=x%20y`. Spaces are %20 (not +), so any server reads the scope the same way. */
  const formEncode = (fields) => Object.keys(fields)
    .map((k) => encodeURIComponent(k) + '=' + encodeURIComponent(fields[k])).join('&');

  function base64url(bytes) {
    let text = '';
    bytes.forEach((b) => { text += String.fromCharCode(b); });
    return btoa(text).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
  }

  const randomText = (byteCount) => base64url(crypto.getRandomValues(new Uint8Array(byteCount)));

  async function codeChallenge(verifier) {
    return base64url(new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(verifier))));
  }

  /** A refused or failed call to the IAM service's token address. status 0: it could not be reached. */
  class TokenError extends Error {
    constructor(status, message) {
      super(message);
      this.status = status;
    }
  }

  /** Step 1 and 2: makes the secrets, remembers them for the way back, and sends the browser to the IAM service. */
  async function startIamSignIn() {
    const iam = iamOf();
    if (!iam) return;
    if (!(window.crypto && crypto.subtle)) {
      // crypto.subtle only exists on https pages and on localhost.
      state.notice = { message: 'Signing in needs a secure page (https, or localhost). This page cannot do it.', reasons: [] };
      render();
      return;
    }
    const verifier = randomText(48);   // 64 characters of A-Z a-z 0-9 - _
    const sent = { verifier, state: randomText(24), nonce: randomText(24), returnHash: '' };
    // An invitation link (#match=...) must survive the trip: the hash cannot go through the redirect address.
    if (/^#match=[A-Za-z0-9-]{8,64}$/.test(location.hash)) sent.returnHash = location.hash;
    try {
      sessionStorage.setItem(PKCE_KEY, JSON.stringify(sent));
    } catch (e) {
      state.notice = { message: 'Your browser is blocking the storage that signing in needs.', reasons: [] };
      render();
      return;
    }
    const query = formEncode({
      response_type: 'code',
      client_id: iam.clientId,
      redirect_uri: iamRedirectUri(),
      scope: iam.scope,
      state: sent.state,
      nonce: sent.nonce,
      code_challenge: await codeChallenge(verifier),
      code_challenge_method: 'S256'
    });
    location.assign(iam.authorizeUrl + '?' + query);
  }

  /** The nonce inside an id token. The token is read, not verified: it came straight from the token address over TLS. */
  function idTokenNonce(idToken) {
    try {
      const part = idToken.split('.')[1].replace(/-/g, '+').replace(/_/g, '/');
      return JSON.parse(atob(part + '==='.slice((part.length + 3) % 4))).nonce;
    } catch (e) {
      return undefined;
    }
  }

  /** One call to the token address (the code exchange, or a refresh). Resolves to the token response. */
  async function tokenRequest(iam, fields) {
    let res;
    try {
      res = await fetch(iam.tokenUrl, {
        method: 'POST',
        headers: { 'Content-Type': 'application/x-www-form-urlencoded', Accept: 'application/json' },
        body: formEncode(fields),
        credentials: 'omit',
        cache: 'no-store'
      });
    } catch (e) {
      throw new TokenError(0, 'The sign-in service could not be reached.');
    }
    let data = null;
    try { data = await res.json(); } catch (e) { /* not JSON */ }
    if (!res.ok || !data || !data.access_token) {
      throw new TokenError(res.status, (data && (data.error_description || data.error)) || 'The sign-in service refused the request.');
    }
    return data;
  }

  /** Keeps a fresh token response: the access token (the key the rest of the page already reads), and the refresh token,
   *  which REPLACES the old one (an old one used again counts as theft and ends the whole sign-in). */
  function keepTokens(tokens) {
    setToken(tokens.access_token);
    if (tokens.refresh_token) writeKey(REFRESH_KEY, tokens.refresh_token); else dropKey(REFRESH_KEY);
    if (tokens.id_token) writeKey(ID_TOKEN_KEY, tokens.id_token);
    const seconds = Number(tokens.expires_in) > 0 ? Number(tokens.expires_in) : 300;
    writeKey(EXPIRES_KEY, String(Date.now() + seconds * 1000));
    scheduleRefresh();
  }

  /** Step 3 and 4, on page load: if the IAM service has just sent the person back (?code=&state= or ?error=), finish the
   *  sign-in. Returns true when this was such a return, whether or not it worked (a failure leaves a notice). */
  async function finishIamSignIn() {
    const iam = iamOf();
    const params = new URLSearchParams(location.search);
    if (!iam || !(params.has('code') || params.has('error'))) return false;
    const code = params.get('code');
    const returnedState = params.get('state');
    const error = params.get('error');
    const description = params.get('error_description');
    let sent = null;
    try { sent = JSON.parse(sessionStorage.getItem(PKCE_KEY)); sessionStorage.removeItem(PKCE_KEY); } catch (e) { sent = null; }
    // The answer is in the address bar: take it out, so a reload or a bookmark cannot replay it and it stays out of the history.
    ['code', 'state', 'error', 'error_description', 'iss'].forEach((k) => params.delete(k));
    const rest = params.toString();
    history.replaceState(null, '', location.pathname + (rest ? '?' + rest : '') + ((sent && sent.returnHash) || location.hash));

    const fail = (message) => {
      state.notice = { message: 'Signing in was not completed. ' + message, reasons: [] };
      return true;
    };
    if (error) return fail(String(description || error).slice(0, 300));
    if (!code || !sent || !returnedState || returnedState !== sent.state) {
      return fail('The answer did not match the request this page sent (a safety check failed). Please try again.');
    }
    try {
      const tokens = await tokenRequest(iam, {
        grant_type: 'authorization_code',
        code,
        redirect_uri: iamRedirectUri(),
        client_id: iam.clientId,
        code_verifier: sent.verifier
      });
      const nonce = tokens.id_token ? idTokenNonce(tokens.id_token) : undefined;
      if (nonce !== undefined && nonce !== sent.nonce) {
        return fail('The answer belongs to a different sign-in than the one this page started. Please try again.');
      }
      keepTokens(tokens);
    } catch (e) {
      return fail(e.message);
    }
    return true;
  }

  let refreshTimer = null;
  let refreshing = null;   // the refresh in progress: callers share it, because a refresh token works once

  /** Plans the next refresh a little before the access token runs out. */
  function scheduleRefresh() {
    clearTimeout(refreshTimer);
    if (!getRefreshToken() || !getToken()) return;
    const left = Math.max(0, getExpiry() - Date.now());
    const lead = Math.min(60000, left * 0.25);
    refreshTimer = setTimeout(refreshOnTimer, Math.min(Math.max(1000, left - lead), 3600000));
  }

  /** Trades the refresh token for a new pair. `staleToken` is the access token that was found wanting (or null): if the
   *  token has changed by the time this runs, another tab already refreshed, and its refresh token is spent, so there is
   *  nothing to do. Resolves to true when a good token is held afterwards. A refusal from the IAM service ends the
   *  sign-in (the tokens are forgotten); an outage does not: the tokens are kept for another try. */
  function refreshTokens(staleToken) {
    if (refreshing) return refreshing;
    const run = async () => {
      const iam = iamOf();
      if (!iam) return false;
      if (getToken() && getToken() !== staleToken) return true;
      const refresh = getRefreshToken();
      if (!refresh) return false;
      try {
        keepTokens(await tokenRequest(iam, { grant_type: 'refresh_token', refresh_token: refresh, client_id: iam.clientId }));
        return true;
      } catch (e) {
        if (e instanceof TokenError && e.status >= 400 && e.status < 500 && e.status !== 429) forgetTokens();
        return false;
      }
    };
    // One tab at a time, so two tabs do not spend the same refresh token.
    const locked = navigator.locks && navigator.locks.request ? navigator.locks.request('chess.refresh', run) : run();
    refreshing = Promise.resolve(locked).finally(() => { refreshing = null; });
    return refreshing;
  }

  async function refreshOnTimer() {
    if (await refreshTokens(getToken())) {
      scheduleRefresh();
      if (state.account && !state.account.signedIn) { await loadAccount(); render(); }
      return;
    }
    if (getRefreshToken()) {
      refreshTimer = setTimeout(refreshOnTimer, 15000);   // the sign-in service could not be reached: try again soon
      return;
    }
    signInRanOut();
    render();
  }

  // A hidden tab's timers are slowed right down, so look again when the person comes back.
  document.addEventListener('visibilitychange', () => {
    if (!document.hidden && iamOf() && getRefreshToken() && getExpiry() - Date.now() < 30000) refreshOnTimer();
  });

  /** On page load, with the IAM service: finish a sign-in the person has just come back from, or quietly renew one that
   *  ran out while the page was closed. */
  async function restoreIamSignIn() {
    if (!iamOf()) return;
    const returned = await finishIamSignIn();
    if (returned) {
      if (getToken()) await loadAccount();
    } else if (!state.account.signedIn && getRefreshToken() && await refreshTokens(null)) {
      if (state.notice && state.notice.stale) state.notice = null;
      await loadAccount();
    }
    scheduleRefresh();
  }

  /** Signs out: gives the refresh token up (best effort), forgets everything, and sends the browser to the IAM service,
   *  which ends its own session and sends the person back here. */
  async function iamSignOut() {
    const iam = iamOf();
    const refresh = getRefreshToken();
    const idToken = readKey(ID_TOKEN_KEY);
    forgetTokens();
    dropKey('chess.gameId');
    if (refresh) {
      try {
        await fetch(iam.revokeUrl, {
          method: 'POST',
          headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
          body: formEncode({ token: refresh, token_type_hint: 'refresh_token', client_id: iam.clientId }),
          credentials: 'omit',
          signal: AbortSignal.timeout ? AbortSignal.timeout(3000) : undefined
        });
      } catch (e) { /* best effort: the sign-out below ends the session anyway */ }
    }
    const fields = { client_id: iam.clientId, post_logout_redirect_uri: iamRedirectUri() };
    if (idToken) fields.id_token_hint = idToken;
    location.assign(iam.logoutUrl + '?' + formEncode(fields));
  }

  function renderAccount() {
    const box = el.account;
    const a = state.account;
    box.replaceChildren();
    if (!a || a.authentication === 'OFF') { box.classList.add('hidden'); return; }
    box.classList.remove('hidden');

    if (a.signedIn) {
      const who = document.createElement('span');
      const name = document.createElement('strong');
      name.textContent = a.name || a.subject;
      who.append('Signed in as ', name);
      const out = document.createElement('button');
      out.textContent = 'Sign out';
      out.addEventListener('click', signOut);
      box.append(who, out);
      return;
    }

    const title = document.createElement('strong');
    title.textContent = 'Sign in to play';
    box.appendChild(title);
    if (iamOf()) {
      const go = document.createElement('button');
      go.className = 'primary';
      go.textContent = 'Sign in';
      go.addEventListener('click', startIamSignIn);
      const hint = document.createElement('p');
      hint.className = 'hint';
      let where = 'the account service';
      try { where = new URL(a.iam.issuer).host; } catch (e) { /* keep the plain words */ }
      hint.textContent = 'You sign in at ' + where + ' and come straight back here.';
      box.append(go, hint);
      return;
    }
    if (a.signInUrl) {
      const link = document.createElement('a');
      link.href = a.signInUrl;
      link.className = 'button-link';
      link.textContent = 'Sign in with your account';
      box.appendChild(link);
    }
    if (a.authentication === 'DEV') {
      const input = document.createElement('input');
      input.type = 'text';
      input.placeholder = 'Your name';
      input.maxLength = 64;
      input.setAttribute('aria-label', 'Your name');
      const go = document.createElement('button');
      go.className = 'primary';
      go.textContent = 'Sign in';
      go.addEventListener('click', () => devSignIn(input.value.trim()));
      input.addEventListener('keydown', (ev) => { if (ev.key === 'Enter') devSignIn(input.value.trim()); });
      const hint = document.createElement('p');
      hint.className = 'hint';
      hint.textContent = 'Development sign-in: no password, and anyone can be anyone. The real sign-in comes from the account service.';
      box.append(input, go, hint);
    }
  }

  /** One request to the API with the token we hold. */
  async function send(method, path, body, anonymous) {
    const token = anonymous ? null : getToken();
    try {
      const headers = {};
      if (body !== undefined) headers['Content-Type'] = 'application/json';
      if (token) headers.Authorization = 'Bearer ' + token;
      const res = await fetch(API + path, {
        method,
        headers,
        body: body === undefined ? undefined : JSON.stringify(body)
      });
      return { res, token };
    } catch (e) {
      setApiUp(false);
      throw new ApiError(0, 'The chess API is not reachable. Nothing was changed.');
    }
  }

  async function call(method, path, body, anonymous) {
    let { res, token } = await send(method, path, body, anonymous);
    // With the IAM service an access token lives minutes. If one is refused, renew it once and send the request again.
    // If that does not work either, the 401 goes to the caller, who shows the sign-in again.
    if (res.status === 401 && !anonymous && iamOf() && getRefreshToken() && await refreshTokens(token)) {
      ({ res } = await send(method, path, body, anonymous));
    }
    setApiUp(true);
    const text = await res.text();
    let data = null;
    try { data = text ? JSON.parse(text) : null; } catch (e) { /* not JSON */ }
    if (!res.ok) {
      throw new ApiError(res.status, (data && data.message) || res.statusText || 'Request failed', data);
    }
    return data;
  }

  const api = {
    health: () => call('GET', '/health'),
    // `anonymous`: ask without the token (to learn how to sign in when the token cannot be checked right now).
    me: (anonymous) => call('GET', '/me', undefined, anonymous),
    create: (body) => call('POST', '/games', body),
    get: (id) => call('GET', '/games/' + id),
    move: (id, body) => call('POST', '/games/' + id + '/moves', body),
    setup: (id, body) => call('POST', '/games/' + id + '/setup', body),
    engineMove: (id) => call('POST', '/games/' + id + '/engine-move'),
    analysis: (id, body) => call('POST', '/games/' + id + '/analysis', body),
    resign: (id) => call('POST', '/games/' + id + '/resign'),
    undo: (id) => call('POST', '/games/' + id + '/undo'),
    createMatch: (body) => call('POST', '/matches', body),
    joinMatch: (id) => call('POST', '/matches/' + id + '/join'),
    getMatch: (id) => call('GET', '/matches/' + id),
    matchTicket: (id) => call('POST', '/matches/' + id + '/ticket'),
    reviewMatch: (id) => call('POST', '/matches/' + id + '/review'),
    puzzleStatus: () => call('GET', '/puzzles/status'),
    nextPuzzle: () => call('GET', '/puzzles/next'),
    attemptPuzzle: (id, uci) => call('POST', '/puzzles/' + id + '/attempt', { uci }),
    giveUpPuzzle: (id) => call('POST', '/puzzles/' + id + '/give-up'),
    settingsOptions: () => call('GET', '/settings/options'),
    settings: () => call('GET', '/settings'),
    coachOverview: () => call('GET', '/coach/overview'),
    coachLessons: () => call('GET', '/coach/lessons'),
    coachLesson: (kind, id) => call('GET', '/coach/games/' + encodeURIComponent(kind.toLowerCase()) + '/' + encodeURIComponent(id) + '/lesson'),
    coachPlan: () => call('GET', '/coach/plan'),
    planDone: (id) => call('POST', '/coach/plan/items/' + encodeURIComponent(id) + '/done'),
    planSkip: (id) => call('POST', '/coach/plan/items/' + encodeURIComponent(id) + '/skip'),
    getPuzzle: (id) => call('GET', '/puzzles/' + encodeURIComponent(id)),
    coachImports: () => call('GET', '/coach/imports'),
    importGames: (body) => call('POST', '/coach/imports', body),
    deleteImport: (id) => call('DELETE', '/coach/imports/' + encodeURIComponent(id)),
    coachWeaknesses: (state) => call('GET', '/coach/weaknesses?state=' + encodeURIComponent(state)),
    coachCategory: (key, opponent) => call('GET', '/coach/weaknesses/' + encodeURIComponent(key) + '?opponent=' + encodeURIComponent(opponent)),
    putSettings: (patch) => call('PUT', '/settings', patch)
  };

  // ---------------------------------------------------------------- reading what the server sent

  /** Reads the FEN text into display fields. This is parsing, not rules. */
  function parseFen(fen) {
    const f = fen.split(' ');
    const pieces = new Map();
    f[0].split('/').forEach((row, i) => {
      let file = 0;
      for (const ch of row) {
        if (ch >= '1' && ch <= '8') {
          file += Number(ch);
        } else {
          pieces.set(FILES[file] + (8 - i), { color: ch === ch.toUpperCase() ? 'WHITE' : 'BLACK', type: ch.toLowerCase() });
          file++;
        }
      }
    });
    return { pieces, castling: f[2] || '-', ep: f[3] || '-' };
  }

  function destsFor(from) {
    const g = state.game;
    if (!g) return [];
    return [...new Set(g.legalMoves.filter((m) => m.startsWith(from)).map((m) => m.slice(2, 4)))];
  }

  const editing = () => !!state.game && state.game.mode === 'SANDBOX' && sandboxMode() === 'edit';
  const sandboxMode = () => document.querySelector('input[name=sbmode]:checked').value;

  // Browsing the moves of a game. The positions come from the server (startFen and history[i].fen). Nothing is computed here.
  const historyLength = () => (state.game ? state.game.history.length : 0);
  /** How many moves have been played in the position on screen. */
  const viewPly = () => {
    const n = historyLength();
    return state.view === null ? n : Math.max(0, Math.min(state.view, n));
  };
  const isLive = () => viewPly() === historyLength();
  function viewFen() {
    const g = state.game;
    const k = viewPly();
    if (k === g.history.length) return g.fen;
    return k === 0 ? g.startFen : g.history[k - 1].fen;
  }

  function goTo(k) {
    if (!state.game || editing()) return;
    state.stepping = false;
    const n = state.game.history.length;
    state.view = k >= n ? null : Math.max(0, k);
    state.selected = null;
    render();
  }

  function canMove() {
    const g = state.game;
    if (!g || state.busy || state.apiUp === false || g.result || !isLive()) return false;
    if (g.mode === 'PLAY' && g.turn !== g.humanColor) return false;
    if (g.mode === 'MATCH' && (g.status !== 'IN_PROGRESS' || g.turn !== g.humanColor || !state.socketUp)) return false;
    if (g.mode === 'PUZZLE' && g.puzzle.status !== 'NEW') return false;
    return !editing() && g.legalMoves.length > 0;
  }

  /** "12. Nf3" for White's move, "12... Nf6" for Black's. */
  const moveLabel = (h) => h.moveNumber + (h.color === 'WHITE' ? '. ' : '... ') + h.san;

  const fmtScore = (cp, mate) => {
    if (mate !== null && mate !== undefined) return mate === 0 ? 'M0' : (mate > 0 ? 'M' + mate : '-M' + Math.abs(mate));
    if (cp === null || cp === undefined) return '—';
    return (cp > 0 ? '+' : '') + (cp / 100).toFixed(2);
  };

  // ---------------------------------------------------------------- drawing

  function render() {
    renderTabs();
    renderAccount();
    renderBoard();
    renderStatus();
    renderControls();
    renderEval();
    renderPanel();
    renderMatch();
    renderPuzzles();
    renderLessons();
    renderCoach();
  }

  function renderBoard() {
    const g = state.game;
    const live = isLive();
    const parsed = g ? parseFen(viewFen()) : parseFen(START_PLACEMENT + ' w - - 0 1');
    // A move just made is drawn at once, before the server has answered. If the server refuses it, it slides back.
    if (state.pending && g && live) {
      const { from, to, promo } = state.pending;
      const mover = parsed.pieces.get(from);
      if (mover) {
        // Only so the board looks right while the server answers: a king that moves two squares takes its rook along, and a
        // pawn that moves sideways onto an empty square took a pawn in passing. The server's answer replaces all of this.
        const emptyTarget = !parsed.pieces.has(to);
        parsed.pieces.delete(from);
        parsed.pieces.set(to, promo ? { color: mover.color, type: promo } : mover);
        const step = to.charCodeAt(0) - from.charCodeAt(0);
        if (mover.type === 'k' && Math.abs(step) === 2) {
          const rank = from[1];
          const rook = parsed.pieces.get((step > 0 ? 'h' : 'a') + rank);
          if (rook && rook.type === 'r') {
            parsed.pieces.delete((step > 0 ? 'h' : 'a') + rank);
            parsed.pieces.set((step > 0 ? 'f' : 'd') + rank, rook);
          }
        } else if (mover.type === 'p' && step !== 0 && emptyTarget) {
          parsed.pieces.delete(to[0] + from[1]);
        }
      }
    }
    const shown = g ? viewPly() : 0;
    // A lesson has no list of moves: it says itself which move is on the board.
    const last = g && shown > 0 ? g.history[shown - 1].uci : (g && g.mark) || null;
    const dests = live && state.selected ? destsFor(state.selected) : [];
    const frag = document.createDocumentFragment();

    for (let r = 0; r < 8; r++) {
      for (let c = 0; c < 8; c++) {
        const rank = state.flipped ? r + 1 : 8 - r;
        const file = state.flipped ? 7 - c : c;
        const sq = FILES[file] + rank;
        const div = document.createElement('div');
        // file is 0-based (a=0) and rank 1-based, so a1 -> 1 (odd) must be dark; h1 -> 8 (even) light.
        div.className = 'sq ' + ((file + rank) % 2 === 0 ? 'light' : 'dark');
        div.dataset.sq = sq;
        const piece = parsed.pieces.get(sq);
        if (last && (sq === last.slice(0, 2) || sq === last.slice(2, 4))) div.classList.add('last');
        if (state.selected === sq) div.classList.add('sel');
        if (g && live && g.checkSquare === sq) div.classList.add('check');
        if (state.hint === sq && g && g.mode === 'PUZZLE') div.classList.add('hint');
        if (dests.includes(sq)) {
          div.classList.add('dest');
          if (piece) div.classList.add('occupied');
        }
        if (c === 0) div.appendChild(coord('rank', String(rank)));
        if (r === 7) div.appendChild(coord('file', FILES[file]));
        if (piece) {
          const p = pieceEl(piece.color, piece.type);
          if (!canMove() && !editing()) p.classList.add('locked');
          // Pieces on a real board never sit quite square. The tilt is the same every time for the same square.
          p.style.setProperty('--tilt', (((file * 7 + rank * 13) % 5) - 2) * 0.7 + 'deg');
          div.appendChild(p);
        }
        frag.appendChild(div);
      }
    }
    el.board.replaceChildren(frag);
    const key = (g ? g.id : '-') + '|' + state.flipped;
    const before = drawn.key === key ? drawn.pieces : null;
    drawn.key = key;
    drawn.pieces = new Map(parsed.pieces);
    animateBoard(before, drawn.pieces);
  }

  // ---------------------------------------------------------------- moving the pieces
  //
  // The board is drawn from scratch every time, so a move is found by comparing what was on screen with what is about to be:
  // a piece that left one square and turned up on another slid there. A captured piece fades, a returning one fades in.
  // This is only presentation. Nothing here decides what a move is.

  const motionOn = () => !PREFERS_REDUCED && settings.movement.speed !== 'off';
  const moveMs = () => (SPEEDS[settings.movement.speed] || SPEEDS.normal)[0];
  // The computer's reply may be given its own, slower pace so it can be followed; without that it moves at the player's pace.
  const engineMs = () => (SPEEDS[settings.movement.speed] || SPEEDS.normal)[settings.movement.paceReply ? 1 : 0];
  const drawn = { key: null, pieces: new Map() };
  const samePiece = (a, b) => !!a && !!b && a.color === b.color && a.type === b.type;
  const squareEl = (sq) => el.board.querySelector('[data-sq="' + sq + '"]');
  const gridOf = (sq) => {
    const file = FILES.indexOf(sq[0]);
    const rank = Number(sq[1]);
    return { col: state.flipped ? 7 - file : file, row: state.flipped ? rank - 1 : 8 - rank };
  };

  function animateBoard(before, after) {
    const now = performance.now();
    // Slides still in the air when the board was redrawn carry on from where they were.
    const running = state.flights.filter((f) => now - f.start < f.ms);
    state.flights = [];
    running.forEach((f) => startFlight(f, now - f.start));
    if (!motionOn() || !before) return;

    const squares = new Set([...before.keys(), ...after.keys()]);
    const changed = [...squares].filter((sq) => !samePiece(before.get(sq), after.get(sq)) && (before.has(sq) || after.has(sq)));
    // One move touches at most four squares (castling). More than that is a jump, such as the start button, not a move.
    if (!changed.length || changed.length > 6) return;

    const ms = state.animMs || moveMs();
    const left = changed.filter((sq) => before.has(sq) && !samePiece(before.get(sq), after.get(sq))).map((sq) => ({ sq, piece: before.get(sq) }));
    const arrived = changed.filter((sq) => after.has(sq) && !samePiece(before.get(sq), after.get(sq))).map((sq) => ({ sq, piece: after.get(sq) }));
    const free = new Set(left.map((l) => l.sq));
    const distance = (a, b) => { const x = gridOf(a); const y = gridOf(b); return Math.hypot(x.col - y.col, x.row - y.row); };
    const flights = [];

    arrived.forEach((a) => {
      const candidates = [...free].filter((sq) => samePiece(before.get(sq), a.piece));
      let from = candidates.sort((p, q) => distance(p, a.sq) - distance(q, a.sq))[0];
      if (!from && a.piece.type !== 'p') {
        // A pawn that reached the far rank is a queen, rook, bishop or knight now: it slid there as a pawn.
        from = [...free].find((sq) => before.get(sq).type === 'p' && before.get(sq).color === a.piece.color && (a.sq[1] === '8' || a.sq[1] === '1'));
      }
      if (from) {
        free.delete(from);
        if (state.noSlide !== a.sq) flights.push({ kind: 'slide', from, to: a.sq, ms });
      } else {
        flights.push({ kind: 'in', to: a.sq, ms });
      }
    });
    // Whatever is left over was taken (or taken back): it fades where it stood.
    free.forEach((sq) => flights.push({ kind: 'out', at: sq, piece: before.get(sq), ms }));

    state.noSlide = null;
    state.animMs = 0;
    flights.forEach((f) => { f.start = now; state.flights.push(f); startFlight(f, 0); });
  }

  /** Starts one slide, fade-in or fade-out, `elapsed` ms into its length (a redraw may have interrupted it). */
  function startFlight(f, elapsed) {
    const ease = 'cubic-bezier(0.22, 0.8, 0.28, 1)';
    if (f.kind === 'slide') {
      const holder = squareEl(f.to);
      const piece = holder && holder.querySelector('.piece:not(.captured)');
      if (!piece) return;
      const a = gridOf(f.from);
      const b = gridOf(f.to);
      const size = el.board.clientWidth / 8;
      holder.style.zIndex = '6';       // it passes over its neighbours, not under them
      const run = piece.animate(
        [{ transform: 'translate(' + (a.col - b.col) * size + 'px,' + (a.row - b.row) * size + 'px) scale(1.08)' },
          { transform: 'translate(0, 0) scale(1)' }],
        { duration: f.ms, delay: -elapsed, easing: ease, fill: 'backwards' }
      );
      run.onfinish = run.oncancel = () => { holder.style.zIndex = ''; };
    } else if (f.kind === 'in') {
      const piece = squareEl(f.to) && squareEl(f.to).querySelector('.piece');
      if (piece) piece.animate([{ opacity: 0, transform: 'scale(0.6)' }, { opacity: 1, transform: 'scale(1)' }],
        { duration: f.ms, delay: -elapsed, easing: ease, fill: 'backwards' });
    } else if (f.kind === 'out') {
      const holder = squareEl(f.at);
      if (!holder) return;
      const ghost = pieceEl(f.piece.color, f.piece.type);
      ghost.classList.add('captured');
      holder.appendChild(ghost);
      // A captured piece stays until the capturer is nearly there.
      const run = ghost.animate([{ opacity: 1, transform: 'scale(1)' }, { opacity: 0, transform: 'scale(0.55)' }],
        { duration: f.ms * 0.6, delay: f.ms * 0.4 - elapsed, easing: 'ease-in', fill: 'both' });
      run.onfinish = run.oncancel = () => ghost.remove();
    }
  }

  function coord(kind, text) {
    const s = document.createElement('span');
    s.className = 'coord ' + kind;
    s.textContent = text;
    return s;
  }

  /** One piece, as a drawing from the set in index.html. */
  function pieceEl(color, type, set) {
    const svg = document.createElementNS(SVG_NS, 'svg');
    svg.setAttribute('viewBox', '0 0 100 100');
    svg.setAttribute('class', 'piece ' + (color === 'WHITE' ? 'w' : 'b'));
    const use = document.createElementNS(SVG_NS, 'use');
    use.setAttribute('href', '#' + (SPRITES[set || settings.pieces.set] || 'mo') + '-' + (color === 'WHITE' ? 'w' : 'b') + '-' + type);
    svg.appendChild(use);
    svg.dataset.type = type;
    svg.dataset.color = color;
    return svg;
  }

  function resultText(result) {
    const why = RESULT_REASON[result.reason] || '';
    if (result.outcome === 'DRAW') return 'Draw ' + why + ' (' + result.score + ')';
    return (result.outcome === 'WHITE_WIN' ? 'White wins ' : 'Black wins ') + why + ' (' + result.score + ')';
  }

  function renderStatus() {
    const g = state.game;
    let text;
    let cls = 'status';
    if (state.busy) {
      text = state.busy;
      cls += ' thinking';
    } else if (!g) {
      text = needsSignIn() ? 'Sign in to play.'
        : state.section === 'friends' ? 'No match yet. Invite a friend to start one.'
          : state.section === 'puzzles' ? 'Press “Solve a puzzle” when you are ready.'
          : state.section === 'lessons' ? 'Choose a game to learn from.'
            : 'No game yet. Choose an opponent, then press “Start the game”.';
    } else if (state.stepping) {
      text = 'Stockfish replies…';
      cls += ' thinking';
    } else if (!isLive()) {
      const k = viewPly();
      text = k === 0 ? 'Viewing the starting position. Press Next to step forward.'
        : 'Viewing the position after ' + moveLabel(g.history[k - 1]) + ' (move ' + k + ' of ' + g.history.length + '). Press Next to step forward.';
      cls += ' reviewing';
    } else if (g.result) {
      text = 'Game over: ' + resultText(g.result);
      cls += ' over';
    } else if (g.mode === 'LESSON') {
      const side = g.turn === 'WHITE' ? 'White' : 'Black';
      text = g.shows === 'before' ? side + ' to move. Find a better move than the one you played.'
        : g.shows === 'played' ? 'The position after your move.'
          : 'The position after the engine’s move.';
    } else if (g.mode === 'PUZZLE') {
      text = g.puzzle.status === 'SOLVED' ? 'Solved!'
        : g.puzzle.status === 'GAVE_UP' ? 'The answer is on the board.'
          : 'Find the best move for ' + (g.turn === 'WHITE' ? 'White' : 'Black') + '.';
      cls += g.puzzle.status === 'SOLVED' ? ' puzzle-solved' : '';
    } else if (g.mode === 'MATCH' && g.status === 'WAITING') {
      text = 'Waiting for your friend to open the link.';
    } else if (g.mode === 'MATCH' && g.status === 'ABORTED') {
      text = 'The match was cancelled.';
      cls += ' over';
    } else if (g.reasons.length) {
      text = 'This position is not legal yet.';
    } else {
      text = (g.turn === 'WHITE' ? 'White' : 'Black') + ' to move';
      if (g.mode === 'PLAY') text += g.turn === g.humanColor ? ' (you)' : ' (Stockfish)';
      if (g.mode === 'MATCH') text += g.turn === g.humanColor ? ' (you)' : ' (' + opponentName() + ')';
      if (g.check) text += ' — check';
      if (g.mode === 'MATCH' && !state.socketUp) text += ' — reconnecting…';
    }
    el.status.className = cls;
    el.status.textContent = text;

    if (state.notice) {
      el.notice.classList.remove('hidden');
      el.notice.replaceChildren();
      const p = document.createElement('div');
      p.textContent = state.notice.message;
      el.notice.appendChild(p);
      if (state.notice.reasons && state.notice.reasons.length) {
        const ul = document.createElement('ul');
        state.notice.reasons.forEach((x) => { const li = document.createElement('li'); li.textContent = x; ul.appendChild(li); });
        el.notice.appendChild(ul);
      }
    } else {
      el.notice.classList.add('hidden');
    }
  }

  function renderControls() {
    const g = state.game;
    const offline = state.apiUp === false;
    const busy = !!state.busy || offline || needsSignIn();
    const sandbox = !!g && g.mode === 'SANDBOX';
    const play = !!g && g.mode === 'PLAY';
    const match = inMatch();
    const puzzle = inPuzzle() || inLesson();

    el.btnNewPlay.disabled = busy;
    el.btnNewSandbox.disabled = busy;
    const running = play && !g.result;
    el.btnNewPlay.textContent = running ? 'Start a new game' : 'Start the game';
    el.boxPlay.classList.toggle('compact', running);
    el.btnOpponents.classList.toggle('hidden', !running);
    el.btnOpponents.textContent = el.boxPlay.classList.contains('open') ? 'Hide the opponents' : 'Choose a different opponent';
    el.btnFlip.disabled = false;
    renderBots();
    // Undo, Analyse and Engine move act on the latest position, so they wait until the board shows it.
    const atLatest = isLive();
    el.btnUndo.disabled = busy || !g || match || puzzle || g.history.length === 0 || !atLatest;
    // Asking the engine during a match would be cheating, so there is no way to do it here.
    el.btnAnalyse.disabled = busy || !g || match || puzzle || !atLatest;
    el.btnEngineMove.disabled = busy || !sandbox || !!g.result || !atLatest;
    const canBrowse = !!g && !editing();
    const k = g ? viewPly() : 0;
    el.btnStart.disabled = !canBrowse || k === 0;
    el.btnPrev.disabled = !canBrowse || k === 0;
    el.btnNext.disabled = !canBrowse || atLatest;
    // On an analysis board the editor owns the board, so browsing waits until "Make moves" is chosen.
    const why = editing() ? 'Choose “Make moves” to browse the moves of this board.' : null;
    el.btnStart.title = why || 'Back to the starting position (Home)';
    el.btnPrev.title = why || 'Previous move (←)';
    el.btnNext.title = why || 'Next move (→). End jumps to the latest position.';
    el.btnEngineMove.classList.toggle('hidden', !sandbox);
    el.btnResign.disabled = busy || !play || !!g.result;
    el.btnResign.classList.toggle('hidden', !play);

    el.boxPlay.classList.toggle('hidden', sandbox);
    $('box-analysis').classList.toggle('hidden', match || puzzle);
    el.boxSandbox.classList.toggle('hidden', !sandbox);
    const showEditor = editing();
    el.editor.classList.toggle('hidden', !showEditor);
    el.tray.classList.toggle('hidden', !showEditor);
    [el.edSide, el.edEp, el.cWK, el.cWQ, el.cBK, el.cBQ, el.btnClear, el.btnStartPos].forEach((x) => { x.disabled = busy; });
    el.skill.disabled = offline;

    if (play) {
      const differs = Number(el.skill.value) !== g.skillLevel;
      el.skillHint.textContent = differs
        ? 'Stockfish will play at level ' + el.skill.value + ' from its next move.'
        : '0 is weakest, 20 is strongest.';
    } else {
      el.skillHint.textContent = '0 is weakest, 20 is strongest. Used when you start a new game.';
    }
  }

  /** The automatic review's best line for the position after k moves, or null when it has not been searched yet. */
  function reviewLine(k) {
    const g = state.game;
    const entry = g && g.review && g.review.positions ? g.review.positions[k] : null;
    return entry ? entry.line : null;
  }

  function renderEval() {
    const g = state.game;
    const bar = el.evalbar;
    bar.classList.toggle('flipped', state.flipped);
    let whitePct = null;
    let label = '—';
    const live = isLive();
    const manual = g && live && g.lines && g.lines.length ? g.lines[0] : null;
    const auto = g && !manual ? reviewLine(viewPly()) : null;
    if (g && live && g.result && !manual) {
      whitePct = g.result.outcome === 'WHITE_WIN' ? 100 : g.result.outcome === 'BLACK_WIN' ? 0 : 50;
      label = g.result.score;
    } else if (manual || auto) {
      // A deeper manual analysis of the current position wins. Otherwise the automatic review's score for the position on screen.
      const top = manual || auto;
      label = fmtScore(top.cp, top.mate);
      if (top.mate !== null && top.mate !== undefined) {
        whitePct = top.mate > 0 ? 100 : 0;
      } else {
        // Display scaling only: maps centipawns onto the bar. The value itself is the server's.
        whitePct = 50 + 50 * (2 / (1 + Math.exp(-0.00368208 * top.cp)) - 1);
      }
    }
    // The bar never goes blank. While the next score is being worked out it keeps the last one (dimmed), and when the new one
    // arrives the fill slides there. With nothing to go on yet it rests at even.
    const pending = whitePct === null;
    if (pending) {
      const kept = state.evalKept && g && state.evalKept.game === g.id ? state.evalKept : null;
      whitePct = kept ? kept.pct : 50;
      label = kept ? kept.label : '—';
    } else {
      state.evalKept = { game: g.id, pct: whitePct, label };
    }
    // During a match or a puzzle the engine's opinion is not for the players to see.
    bar.classList.toggle('off', state.section !== 'home' || inMatch() || inPuzzle() || inLesson());
    bar.classList.toggle('pending', pending);
    el.evalBlack.style.height = (100 - whitePct) + '%';
    el.evalLabel.textContent = label;
    const blackAhead = whitePct < 50;
    // Put the number on the leading side's end of the bar.
    bar.classList.toggle('label-top', state.flipped ? !blackAhead : blackAhead);
    bar.classList.toggle('black-ahead', blackAhead);
  }

  function lineRow(l, best, title) {
    const row = document.createElement('div');
    row.className = 'line' + (best ? ' best' : '');
    const e = document.createElement('span');
    e.className = 'ev';
    e.textContent = fmtScore(l.cp, l.mate);
    const t = document.createElement('span');
    t.textContent = l.text;
    const d = document.createElement('span');
    d.className = 'depth';
    d.textContent = 'd' + l.depth;
    row.append(e, t, d);
    row.title = title;
    return row;
  }

  function renderPanel() {
    const g = state.game;

    // reasons the position is illegal
    if (g && g.reasons.length) {
      el.reasons.classList.remove('hidden');
      el.reasons.replaceChildren();
      const head = document.createElement('div');
      head.textContent = 'Not a legal position. Play, engine move and analysis are refused until it is fixed:';
      const ul = document.createElement('ul');
      g.reasons.forEach((x) => { const li = document.createElement('li'); li.textContent = x; ul.appendChild(li); });
      el.reasons.append(head, ul);
    } else {
      el.reasons.classList.add('hidden');
    }

    // How good the move that led to the position on screen was. A deeper manual analysis of the latest move wins;
    // otherwise the grade comes from the automatic review.
    const ev = g && isLive() ? g.lastEvaluation : null;
    const moved = g && viewPly() > 0 ? g.history[viewPly() - 1] : null;
    if (ev) {
      el.lastEval.classList.remove('hidden');
      el.lastEval.replaceChildren();
      const line1 = document.createElement('div');
      const badge = document.createElement('span');
      badge.className = 'badge ' + ev.classification;
      badge.textContent = ev.classification;
      line1.append(document.createTextNode(ev.moveSan + ' '), badge);
      const line2 = document.createElement('div');
      line2.className = 'hint';
      const side = ev.perspective === 'WHITE' ? 'White' : 'Black';
      line2.textContent = 'From ' + side + "'s side: " + fmtScore(ev.before.cp, ev.before.mate) + ' before, ' +
        fmtScore(ev.after.cp, ev.after.mate) + ' after' +
        (ev.centipawnLoss > 0 ? ' (gave away ' + ev.centipawnLoss + ' cp)' : '') +
        (ev.bestMoveUci !== ev.moveUci ? '. Engine preferred ' + ev.bestMoveSan + '.' : '.') + ' Depth ' + ev.depth + '.';
      el.lastEval.append(line1, line2);
    } else if (moved && moved.classification) {
      el.lastEval.classList.remove('hidden');
      el.lastEval.replaceChildren();
      const line1 = document.createElement('div');
      const badge = document.createElement('span');
      badge.className = 'badge ' + moved.classification;
      badge.textContent = moved.classification;
      line1.append(document.createTextNode(moveLabel(moved) + ' '), badge);
      const line2 = document.createElement('div');
      line2.className = 'hint';
      const bits = [];
      if (moved.centipawnLoss > 0) bits.push('Gave away ' + moved.centipawnLoss + ' cp');
      if (moved.bestMoveSan && moved.bestMoveSan !== moved.san) bits.push('Engine preferred ' + moved.bestMoveSan);
      if (!bits.length) bits.push('The engine’s first choice');
      const depth = g.review && g.review.depth ? ' at depth ' + g.review.depth : '';
      line2.textContent = bits.join('. ') + '. Automatic analysis' + depth + '.';
      el.lastEval.append(line1, line2);
    } else {
      el.lastEval.classList.add('hidden');
    }

    // engine lines: a manual analysis of the latest position, else the automatic review's line for the position on screen
    el.linesOut.replaceChildren();
    const autoEntry = g && g.review && g.review.positions ? g.review.positions[viewPly()] : null;
    if (g && isLive() && g.lines && g.lines.length) {
      g.lines.forEach((l, i) => {
        el.linesOut.appendChild(lineRow(l, i === 0, i === 0 ? 'Best line. Scores are from White’s point of view.' : 'Alternative line'));
      });
    } else if (autoEntry && autoEntry.line) {
      el.linesOut.appendChild(lineRow(autoEntry.line, true, 'Best line found by the automatic analysis. Scores are from White’s point of view.'));
      const p = document.createElement('p');
      p.className = 'hint';
      p.textContent = isLive()
        ? 'Automatic analysis, one line. Press Analyse for a deeper look at this position.'
        : 'Automatic analysis of this position, one line.';
      el.linesOut.appendChild(p);
    } else if (g && !state.busy) {
      const p = document.createElement('p');
      p.className = 'hint';
      if (!isLive()) {
        p.textContent = 'This position has not been analysed yet.';
      } else {
        p.textContent = g.mode === 'PLAY'
          ? 'Press Analyse to ask Stockfish about this position and your last move.'
          : 'Press Analyse to evaluate the current placement.';
      }
      el.linesOut.appendChild(p);
    }

    // history, straight from the server's list. The move that led to the position on screen is highlighted.
    const keepScroll = el.history.scrollTop;
    el.history.replaceChildren();
    const rows = [];
    const shown = g ? viewPly() : 0;
    if (g) {
      g.history.forEach((h, i) => {
        let row = rows.find((r) => r.n === h.moveNumber);
        if (!row) { row = { n: h.moveNumber, w: null, b: null }; rows.push(row); }
        row[h.color === 'WHITE' ? 'w' : 'b'] = { h, ply: i + 1, current: i + 1 === shown };
      });
    }
    rows.forEach((r) => {
      const li = document.createElement('li');
      const n = document.createElement('span');
      n.className = 'num';
      n.textContent = r.n + '.';
      li.append(n, moveCell(r.w), moveCell(r.b));
      el.history.appendChild(li);
    });
    el.historyEmpty.classList.toggle('hidden', rows.length > 0);
    keepInView(keepScroll);

    renderReviewStatus();
    el.fen.textContent = g ? viewFen() : '—';
  }

  /** Puts the list back where the reader had it, then scrolls only as far as needed to show the highlighted move. */
  function keepInView(previousScroll) {
    const box = el.history;
    box.scrollTop = previousScroll;
    const cur = box.querySelector('.mv.current');
    if (!cur) return;
    const c = box.getBoundingClientRect();
    const r = cur.getBoundingClientRect();
    if (r.bottom > c.bottom) box.scrollTop += r.bottom - c.bottom;
    else if (r.top < c.top) box.scrollTop -= c.top - r.top;
  }

  function renderReviewStatus() {
    const g = state.game;
    const rv = g && g.review;
    const p = el.reviewStatus;
    p.classList.remove('warn');
    if (!rv || (rv.total === 0 && !rv.error)) {
      p.classList.add('hidden');
      return;
    }
    const depth = rv.depth ? ' (depth ' + rv.depth + ', one line)' : '';
    if (rv.error) {
      p.textContent = 'Automatic analysis is not running. ' + rv.error;
      p.classList.add('warn');
    } else if (rv.running) {
      p.textContent = 'Analysing every move… ' + rv.analysed + ' of ' + rv.total + ' positions done' + depth + '.';
    } else if (rv.analysed >= rv.total) {
      p.textContent = 'Every move has been analysed' + depth + '.';
    } else if (rv.analysed === 0) {
      p.classList.add('hidden');
      return;
    } else {
      p.textContent = rv.analysed + ' of ' + rv.total + ' positions analysed' + depth + '.';
    }
    p.classList.remove('hidden');
  }

  function moveCell(entry) {
    const s = document.createElement('span');
    s.className = 'mv';
    if (!entry) { s.textContent = '…'; s.style.opacity = '0.4'; return s; }
    s.classList.add('clickable');
    if (entry.current) s.classList.add('current');
    s.textContent = entry.h.san;
    s.addEventListener('click', () => goTo(entry.ply));
    const h = entry.h;
    if (h.classification) {
      const tag = document.createElement('span');
      tag.className = 'tag ' + h.classification;
      tag.textContent = h.classification;
      s.appendChild(tag);
      const bits = [h.classification];
      if (h.centipawnLoss > 0) bits.push('gave away ' + h.centipawnLoss + ' cp');
      if (h.bestMoveSan && h.bestMoveSan !== h.san) bits.push('engine preferred ' + h.bestMoveSan);
      s.title = bits.join(', ');
    }
    return s;
  }

  // ---------------------------------------------------------------- applying server answers

  let stepTimer = null;

  /** The server answers a move in a game against Stockfish with both moves at once. Show them one after the other, with
   *  a pause in between, so the computer's move can be seen being made and is not just there. */
  function stepEngineReply(g) {
    clearTimeout(stepTimer);
    const waited = performance.now() - state.pendingSince;
    const pace = moveMs() / SPEEDS.normal[0];  // a slower setting also waits a little longer before the reply
    state.view = g.history.length - 1;       // the board as it was after the player's move
    state.stepping = true;
    stepTimer = setTimeout(() => {
      if (!state.stepping || !state.game || state.game.id !== g.id) return;
      state.stepping = false;
      state.view = null;
      state.animMs = engineMs();
      render();
    }, Math.max(200 * pace, 560 * pace - waited));
  }

  function setGame(g) {
    if (state.section !== 'home') {
      // The answer arrived after you moved to another section. It belongs on Home, so it waits there.
      state.stash.home = Object.assign({ flipped: false, hint: null }, state.stash.home, { game: g, view: null });
      render();
      return;
    }
    state.hint = null;
    state.pending = null;
    clearTimeout(stepTimer);
    state.stepping = false;
    const previous = state.game;
    const engineReplied = !!previous && previous.id === g.id && g.mode === 'PLAY' && state.view === null
      && g.history.length >= previous.history.length + 2 && motionOn();
    // A different game, or any move played or taken back: go to the latest position again.
    if (!previous || previous.id !== g.id || previous.history.length !== g.history.length) state.view = null;
    state.game = g;
    state.selected = null;
    state.notice = null;
    try { localStorage.setItem('chess.gameId', g.id); } catch (e) { /* storage may be blocked */ }
    syncEditor();
    if (g.mode === 'PLAY' && typeof g.skillLevel === 'number') {
      el.skill.value = g.skillLevel;
      el.skillOut.textContent = g.skillLevel;
    }
    if (engineReplied) stepEngineReply(g);
    render();
    scheduleReviewPoll();
  }

  // ---------------------------------------------------------------- automatic analysis results arrive in the background

  let reviewTimer = null;

  /** While the server is still analysing the game's moves, ask for the game again until it is done. */
  function scheduleReviewPoll() {
    clearTimeout(reviewTimer);
    const g = state.game;
    if (!g || !g.review || !g.review.running || state.apiUp === false) return;
    reviewTimer = setTimeout(pollReview, 700);
  }

  async function pollReview() {
    const g = state.game;
    if (!g) return;
    try {
      const fresh = await api.get(g.id);
      // Use it only if nothing else happened to the game while we waited. Only the review part is new.
      if (state.game && state.game.id === fresh.id && !state.busy
          && state.game.history.length === fresh.history.length && state.game.fen === fresh.fen) {
        state.game = fresh;
        renderEval();
        renderPanel();
      }
    } catch (e) {
      return;      // the health check notices a down API and reloads the game when it is back
    }
    scheduleReviewPoll();
  }

  function syncEditor() {
    const g = state.game;
    if (!g) return;
    const p = parseFen(g.fen);
    el.edSide.value = g.turn;
    el.cWK.checked = p.castling.includes('K');
    el.cWQ.checked = p.castling.includes('Q');
    el.cBK.checked = p.castling.includes('k');
    el.cBQ.checked = p.castling.includes('q');
    el.edEp.value = p.ep === '-' ? '' : p.ep;
    if (el.edEp.value !== (p.ep === '-' ? '' : p.ep)) {
      // a square outside the usual list: show it anyway so the board never lies about what is stored
      const o = document.createElement('option');
      o.value = p.ep; o.textContent = p.ep;
      el.edEp.appendChild(o);
      el.edEp.value = p.ep;
    }
  }

  function showError(e) {
    const reasons = e.body && Array.isArray(e.body.reasons) ? e.body.reasons : [];
    state.notice = { message: e.message, reasons: reasons.filter((r) => r !== e.message) };
  }

  /** Runs one server action: shows what is happening, sends it, draws the answer or the error. */
  async function act(label, fn) {
    if (state.busy) return;
    state.busy = label;
    state.notice = null;
    render();
    try {
      const g = await fn();
      state.busy = null;
      if (g) setGame(g); else render();
    } catch (e) {
      state.busy = null;
      state.selected = null;
      state.pending = null;
      if (e instanceof ApiError && e.status === 401) {
        signInRanOut();
        render();
        return;
      }
      if (e instanceof ApiError) {
        showError(e);
        // the server may have changed the game even though this call failed (it never does for moves, but resync is cheap)
        if (e.status === 0) { render(); return; }
        if (state.game && e.status !== 404) {
          try { state.game = await api.get(state.game.id); syncEditor(); } catch (ignored) { /* keep what we have */ }
        }
      } else {
        state.notice = { message: 'Unexpected error: ' + e.message, reasons: [] };
        console.error(e);
      }
      render();
    }
  }

  // ---------------------------------------------------------------- moves

  function attemptMove(from, to) {
    const g = state.game;
    if (g.legalMoves.includes(from + to + 'q')) {
      if (settings.onBoard.autoQueen) sendMove(from + to + 'q');
      else askPromotion(from, to, g.turn);
    } else {
      sendMove(from + to);
    }
  }

  function sendMove(uci) {
    const g = state.game;
    if (g.mode === 'PUZZLE') {
      tryPuzzleMove(uci);
      return;
    }
    if (g.mode === 'LESSON') {
      tryLessonMove(uci);
      return;
    }
    if (g.mode === 'MATCH') {
      // The server decides. Whatever it answers (the new state, or an error) is what gets drawn.
      state.selected = null;
      liveSend({ type: 'move', uci, ply: g.history.length });
      renderBoard();
      return;
    }
    const body = { uci };
    if (g.mode === 'PLAY') body.skillLevel = Number(el.skill.value);
    state.selected = null;
    // Show the move now. In a game against Stockfish the answer takes a moment, and a board that does nothing for half a
    // second looks broken. The server still decides: if it refuses the move, the piece slides back.
    state.pending = { from: uci.slice(0, 2), to: uci.slice(2, 4), promo: uci.length > 4 ? uci[4] : null };
    state.pendingSince = performance.now();
    state.noSlide = dropped === uci.slice(2, 4) ? dropped : null;
    dropped = null;
    state.animMs = 0;
    act(g.mode === 'PLAY' ? 'Stockfish is thinking' : 'Sending move', () => api.move(g.id, body));
  }

  function askPromotion(from, to, color) {
    el.promotion.replaceChildren();
    const inner = document.createElement('div');
    inner.className = 'box-inner';
    const title = document.createElement('p');
    title.textContent = 'Promote to';
    const choices = document.createElement('div');
    choices.className = 'choices';
    [['q', 'Queen'], ['r', 'Rook'], ['b', 'Bishop'], ['n', 'Knight']].forEach(([t, name]) => {
      const b = document.createElement('button');
      b.className = color === 'WHITE' ? 'w' : 'b';
      b.appendChild(pieceEl(color, t));
      b.title = name;
      b.setAttribute('aria-label', name);
      b.addEventListener('click', () => { closePromotion(); sendMove(from + to + t); });
      choices.appendChild(b);
    });
    inner.append(title, choices);
    el.promotion.appendChild(inner);
    el.promotion.classList.remove('hidden');
    choices.firstChild.focus();
  }

  function closePromotion() {
    el.promotion.classList.add('hidden');
    el.promotion.replaceChildren();
  }
  el.promotion.addEventListener('click', (e) => { if (e.target === el.promotion) closePromotion(); });
  document.addEventListener('keydown', (e) => { if (e.key === 'Escape') closePromotion(); });

  // ---------------------------------------------------------------- sandbox setup

  /** Builds the full setup from what the server last sent, lets {@code mutate} change the piece map, and sends it. */
  function sendSetup(mutate, overrides) {
    const g = state.game;
    const pieces = parseFen(g.fen).pieces;
    if (mutate) mutate(pieces);
    const o = overrides || {};
    const body = {
      pieces: [...pieces.entries()].map(([square, p]) => ({ square, color: p.color, type: p.type })),
      sideToMove: o.sideToMove || el.edSide.value,
      castling: o.castling || {
        whiteKingSide: el.cWK.checked, whiteQueenSide: el.cWQ.checked,
        blackKingSide: el.cBK.checked, blackQueenSide: el.cBQ.checked
      },
      enPassant: o.enPassant !== undefined ? o.enPassant : (el.edEp.value || null)
    };
    act('Saving position', () => api.setup(g.id, body));
  }

  // ---------------------------------------------------------------- dragging (pointer events: mouse, pen, touch)

  let drag = null;
  let dropped = null;

  function squareAt(x, y) {
    const t = document.elementFromPoint(x, y);
    const sq = t && t.closest ? t.closest('#board [data-sq]') : null;
    return sq ? sq.dataset.sq : null;
  }

  function beginDrag(ev, info) {
    drag = Object.assign({ startX: ev.clientX, startY: ev.clientY, moved: false, ghost: null }, info);
    window.addEventListener('pointermove', onPointerMove);
    window.addEventListener('pointerup', onPointerUp);
    window.addEventListener('pointercancel', cancelDrag);
  }

  function onPointerMove(ev) {
    if (!drag) return;
    if (!drag.moved && Math.hypot(ev.clientX - drag.startX, ev.clientY - drag.startY) > 4) {
      drag.moved = true;
      const size = el.board.getBoundingClientRect().width / 8;
      const ghost = pieceEl(drag.piece.color, drag.piece.type);
      ghost.classList.add('ghost');
      ghost.style.width = ghost.style.height = (size * 0.95) + 'px';
      document.body.appendChild(ghost);
      drag.ghost = ghost;
      if (drag.from) {
        const src = el.board.querySelector('[data-sq="' + drag.from + '"] .piece');
        if (src) src.classList.add('dragging-source');
      }
    }
    if (drag.moved) {
      drag.ghost.style.left = ev.clientX + 'px';
      drag.ghost.style.top = ev.clientY + 'px';
      el.board.querySelectorAll('.drop-target').forEach((n) => n.classList.remove('drop-target'));
      const sq = squareAt(ev.clientX, ev.clientY);
      if (sq && (drag.kind !== 'move' || destsFor(drag.from).includes(sq))) {
        el.board.querySelector('[data-sq="' + sq + '"]').classList.add('drop-target');
      }
    }
  }

  function endDrag() {
    window.removeEventListener('pointermove', onPointerMove);
    window.removeEventListener('pointerup', onPointerUp);
    window.removeEventListener('pointercancel', cancelDrag);
    if (drag && drag.ghost) drag.ghost.remove();
    el.board.querySelectorAll('.drop-target').forEach((n) => n.classList.remove('drop-target'));
    el.board.querySelectorAll('.dragging-source').forEach((n) => n.classList.remove('dragging-source'));
    const d = drag;
    drag = null;
    return d;
  }

  function cancelDrag() { endDrag(); }

  function onPointerUp(ev) {
    const d = endDrag();
    if (!d) return;
    const dragOnly = d.kind === 'move' && !settings.movement.clickToMove;
    if (!d.moved) {                       // a plain click is handled when the pointer went down
      if (dragOnly) { state.selected = null; renderBoard(); }
      return;
    }
    const target = squareAt(ev.clientX, ev.clientY);
    if (d.kind === 'move') {
      if (target && target !== d.from && destsFor(d.from).includes(target)) {
        dropped = target;     // it is already where the player let go of it, so it should not slide there
        attemptMove(d.from, target);
      }
      if (dragOnly) { state.selected = null; renderBoard(); }
    } else if (d.kind === 'edit') {
      if (target === d.from) return;
      sendSetup((pieces) => {
        pieces.delete(d.from);                         // dragged off the board removes it
        if (target) pieces.set(target, d.piece);
      });
    } else if (d.kind === 'tray') {
      if (target) sendSetup((pieces) => pieces.set(target, d.piece));
    }
  }

  el.board.addEventListener('pointerdown', (ev) => {
    if (ev.button !== 0 || state.busy || state.apiUp === false || !state.game) return;
    const sqEl = ev.target.closest('[data-sq]');
    if (!sqEl) return;
    const sq = sqEl.dataset.sq;
    const piece = parseFen(state.game.fen).pieces.get(sq);

    if (editing()) {
      if (!piece) return;
      ev.preventDefault();
      beginDrag(ev, { kind: 'edit', from: sq, piece });
      return;
    }
    if (!canMove()) return;
    ev.preventDefault();
    const { clickToMove, dragToMove } = settings.movement;
    if (clickToMove && state.selected && state.selected !== sq && destsFor(state.selected).includes(sq)) {
      attemptMove(state.selected, sq);       // second click of click-click
      return;
    }
    if (piece && destsFor(sq).length) {
      // Picking a piece up shows where it can go, whether it is then dragged or clicked on. Without click-to-move the
      // selection lasts only as long as the drag (see onPointerUp).
      state.selected = sq;
      renderBoard();
      if (dragToMove) beginDrag(ev, { kind: 'move', from: sq, piece });
    } else {
      state.selected = null;
      renderBoard();
    }
  });

  function buildTray() {
    [['WHITE', el.trayWhite], ['BLACK', el.trayBlack]].forEach(([color, row]) => {
      TRAY_ORDER.forEach((type) => {
        const cell = document.createElement('div');
        cell.className = 'tray-piece';
        cell.title = (color === 'WHITE' ? 'White ' : 'Black ') + ({ k: 'king', q: 'queen', r: 'rook', b: 'bishop', n: 'knight', p: 'pawn' })[type];
        cell.appendChild(pieceEl(color, type));
        cell.addEventListener('pointerdown', (ev) => {
          if (ev.button !== 0 || state.busy || state.apiUp === false || !editing()) return;
          ev.preventDefault();
          beginDrag(ev, { kind: 'tray', from: null, piece: { color, type } });
        });
        row.appendChild(cell);
      });
    });
  }

  // ---------------------------------------------------------------- buttons and inputs

  el.btnNewPlay.addEventListener('click', () => {
    const color = el.side.value;
    act('Starting a game', () => api.create({ mode: 'PLAY', humanColor: color, skillLevel: Number(el.skill.value) })).then(() => {
      if (state.game && state.game.mode === 'PLAY') { state.flipped = state.game.humanColor === 'BLACK'; render(); }
    });
  });

  el.btnNewSandbox.addEventListener('click', () => {
    document.querySelector('input[name=sbmode][value=edit]').checked = true;
    state.flipped = false;
    act('Creating an analysis board', () => api.create({ mode: 'SANDBOX' }));
  });

  el.btnFlip.addEventListener('click', () => { state.flipped = !state.flipped; render(); });

  // Browsing the moves: previous, next, and back to the start. Only changes what is drawn, never the game.
  el.btnStart.addEventListener('click', () => goTo(0));
  el.btnPrev.addEventListener('click', () => goTo(viewPly() - 1));
  el.btnNext.addEventListener('click', () => goTo(viewPly() + 1));
  document.addEventListener('keydown', (e) => {
    if (e.altKey || e.ctrlKey || e.metaKey || !state.game || PAGE_TABS.includes(state.tab)) return;
    const t = e.target;
    if (t && (t.tagName === 'INPUT' || t.tagName === 'SELECT' || t.tagName === 'TEXTAREA' || t.isContentEditable)) return;
    if (!el.promotion.classList.contains('hidden')) return;
    const n = state.game.history.length;
    if (e.key === 'ArrowLeft') goTo(viewPly() - 1);
    else if (e.key === 'ArrowRight') goTo(viewPly() + 1);
    else if (e.key === 'Home') goTo(0);
    else if (e.key === 'End') goTo(n);
    else return;
    e.preventDefault();
  });
  el.btnUndo.addEventListener('click', () => act('Undoing', () => api.undo(state.game.id)));
  el.btnResign.addEventListener('click', () => {
    if (!settings.onBoard.confirmResign || window.confirm('Resign this game?')) act('Resigning', () => api.resign(state.game.id));
  });
  el.btnEngineMove.addEventListener('click', () => {
    state.animMs = engineMs();
    act('Stockfish is thinking', () => api.engineMove(state.game.id));
  });
  el.btnAnalyse.addEventListener('click', () => {
    const depth = Math.max(1, Math.min(25, Number(el.depth.value) || 18));
    el.depth.value = depth;
    act('Stockfish is analysing', () => api.analysis(state.game.id, { depth, multipv: Number(el.lines.value) }));
  });

  el.skill.addEventListener('input', () => { el.skillOut.textContent = el.skill.value; savePref('chess.skill', el.skill.value); renderControls(); });

  document.querySelectorAll('input[name=sbmode]').forEach((r) => r.addEventListener('change', () => { state.selected = null; render(); }));
  [el.edSide, el.edEp, el.cWK, el.cWQ, el.cBK, el.cBQ].forEach((x) => x.addEventListener('change', () => { if (state.game) sendSetup(null); }));
  el.btnClear.addEventListener('click', () => sendSetup((pieces) => pieces.clear()));
  el.btnStartPos.addEventListener('click', () => {
    sendSetup((pieces) => {
      pieces.clear();
      parseFen(START_PLACEMENT + ' w - - 0 1').pieces.forEach((v, k) => pieces.set(k, v));
    }, {
      sideToMove: 'WHITE',
      castling: { whiteKingSide: true, whiteQueenSide: true, blackKingSide: true, blackQueenSide: true },
      enPassant: null
    });
  });

  // ---------------------------------------------------------------- playing a friend

  const MATCH_KEY = 'chess.matchId';
  const live = { id: null, ws: null, attempts: 0, timer: null };

  const inMatch = () => !!state.game && state.game.mode === 'MATCH';
  const matchActive = () => inMatch() && (state.game.status === 'WAITING' || state.game.status === 'IN_PROGRESS');
  const otherSide = (c) => (c === 'WHITE' ? 'BLACK' : 'WHITE');

  function opponentName() {
    const g = state.game;
    const seat = g.humanColor === 'WHITE' ? g.black : g.white;
    return seat ? seat.name : 'your friend';
  }

  /** The match as the server just described it. Drawn exactly like a game. */
  function setMatch(m) {
    if (state.section !== 'friends') {
      // The match goes on in the background while you are somewhere else. Its board is kept for when you come back.
      const held = state.stash.friends;
      const first = !held || !held.game || held.game.id !== m.id;
      state.stash.friends = { game: m, view: null, hint: null, flipped: first ? m.humanColor === 'BLACK' : held.flipped };
      state.matchAt = performance.now();
      render();
      return;
    }
    const previous = state.game;
    const first = !previous || previous.id !== m.id;
    if (first || previous.history.length !== m.history.length) state.view = null;
    state.game = m;
    state.matchAt = performance.now();
    state.selected = null;
    state.notice = null;
    if (first) state.flipped = m.humanColor === 'BLACK';
    render();
  }

  /** Opens (and keeps open) the WebSocket of a match. */
  function openLive(id) {
    closeLive();
    live.id = id;
    live.attempts = 0;
    try { localStorage.setItem(MATCH_KEY, id); } catch (e) { /* storage may be blocked */ }
    connectLive();
  }

  function closeLive() {
    clearTimeout(live.timer);
    const ws = live.ws;
    live.id = null;
    live.ws = null;
    state.socketUp = false;
    if (ws) { ws.onclose = null; try { ws.close(); } catch (e) { /* already closed */ } }
  }

  /** Stops watching a match and forgets it. The board it was drawn on is cleared if it is still showing. */
  function leaveMatch() {
    closeLive();
    try { localStorage.removeItem(MATCH_KEY); } catch (e) { /* ignore */ }
    if (inMatch()) { state.game = null; state.view = null; }
    delete state.stash.friends;
  }

  function matchGone() {
    leaveMatch();
    state.notice = { message: 'That match is gone. The server was restarted, or you are not one of its players: matches are kept in memory only.', reasons: [] };
    render();
  }

  async function connectLive() {
    const id = live.id;
    if (!id) return;
    let ticket;
    try {
      // Browsers cannot put the token on a WebSocket, so a one-use ticket goes in the address instead.
      ticket = (await api.matchTicket(id)).ticket;
    } catch (e) {
      if (live.id !== id) return;
      if (e instanceof ApiError && e.status === 401) { signInRanOut(); render(); return; }
      if (e instanceof ApiError && e.status === 404) { matchGone(); return; }
      retryLive();
      return;
    }
    if (live.id !== id) return;
    const scheme = location.protocol === 'https:' ? 'wss://' : 'ws://';
    const ws = new WebSocket(scheme + location.host + API + '/matches/' + encodeURIComponent(id) + '/live?ticket=' + encodeURIComponent(ticket));
    live.ws = ws;
    ws.onopen = () => { live.attempts = 0; state.socketUp = true; render(); };
    ws.onmessage = (ev) => {
      let m;
      try { m = JSON.parse(ev.data); } catch (e) { return; }
      onLive(m);
    };
    ws.onclose = () => {
      if (live.ws !== ws) return;
      live.ws = null;
      state.socketUp = false;
      render();
      retryLive();
    };
  }

  /** Tries again, a little later each time. The match itself is not affected: its clocks are the server's. */
  function retryLive() {
    clearTimeout(live.timer);
    if (!live.id) return;
    const g = state.game;
    if (g && g.mode === 'MATCH' && (g.status === 'FINISHED' || g.status === 'ABORTED')) return;
    const wait = Math.min(10000, 500 * Math.pow(2, live.attempts++));
    live.timer = setTimeout(connectLive, wait);
  }

  function onLive(m) {
    if (m.type === 'state') {
      setMatch(m.match);
    } else if (m.type === 'error') {
      state.notice = { message: m.message, reasons: [] };
      state.selected = null;
      render();
    }
  }

  function liveSend(message) {
    if (!live.ws || live.ws.readyState !== WebSocket.OPEN) {
      state.notice = { message: 'Not connected to the match right now. Reconnecting…', reasons: [] };
      render();
      return false;
    }
    live.ws.send(JSON.stringify(message));
    return true;
  }

  function matchProblem(e) {
    if (e instanceof ApiError && e.status === 401) { signInRanOut(); return; }
    if (e instanceof ApiError) { showError(e); return; }
    state.notice = { message: 'Unexpected error: ' + e.message, reasons: [] };
    console.error(e);
  }

  async function makeMatch() {
    const body = { color: el.fcolor.value };
    if (el.tc.value !== 'none') {
      const [initial, increment] = el.tc.value.split('+').map(Number);
      body.timeControl = { initialSeconds: initial, incrementSeconds: increment };
    }
    state.busy = 'Making the match';
    state.notice = null;
    render();
    try {
      const m = await api.createMatch(body);
      state.busy = null;
      setMatch(m);
      openLive(m.id);
    } catch (e) {
      state.busy = null;
      matchProblem(e);
      render();
    }
  }

  /** Someone opened an invitation link: take the seat and start watching. */
  async function joinFromLink(id) {
    state.busy = 'Joining the match';
    setTab('friends');
    try {
      const m = await api.joinMatch(id);
      state.busy = null;
      setMatch(m);
      openLive(id);
    } catch (e) {
      state.busy = null;
      if (e instanceof ApiError && e.status === 404) {
        state.notice = { message: 'That match does not exist. The link may be old, or the server was restarted: matches are kept in memory only.', reasons: [] };
      } else if (e instanceof ApiError && e.status === 409) {
        state.notice = { message: e.message, reasons: [] };
      } else {
        matchProblem(e);
      }
      render();
    }
  }

  /** On load: follow an invitation link, or pick up the match that was open before the page was reloaded. */
  async function resumeMatch() {
    const link = /^#match=([A-Za-z0-9-]{8,64})$/.exec(location.hash);
    if (link) {
      history.replaceState(null, '', location.pathname + location.search);
      await joinFromLink(link[1]);
      return true;
    }
    let id = null;
    try { id = localStorage.getItem(MATCH_KEY); } catch (e) { /* ignore */ }
    if (!id) return false;
    try {
      const m = await api.getMatch(id);
      if (m.status !== 'WAITING' && m.status !== 'IN_PROGRESS') {
        try { localStorage.removeItem(MATCH_KEY); } catch (e) { /* ignore */ }
        return false;
      }
      setMatch(m);
      openLive(id);
      return true;
    } catch (e) {
      try { localStorage.removeItem(MATCH_KEY); } catch (x) { /* ignore */ }
      return false;
    }
  }

  const two = (n) => String(n).padStart(2, '0');

  /** 4:07, 1:02:09, or 9.4 for the last ten seconds. */
  function fmtClock(ms) {
    if (ms < 10000) return (Math.floor(ms / 100) / 10).toFixed(1);
    const total = Math.ceil(ms / 1000);
    const h = Math.floor(total / 3600);
    const m = Math.floor((total % 3600) / 60);
    const sec = total % 60;
    return h > 0 ? h + ':' + two(m) + ':' + two(sec) : m + ':' + two(sec);
  }

  /** What a clock shows now: the server's last figure, less the time since it arrived if the clock is running. */
  function clockMs(color) {
    const g = state.game;
    if (!g || !g.clocks) return null;
    const base = color === 'WHITE' ? g.clocks.whiteMillis : g.clocks.blackMillis;
    if (g.status === 'IN_PROGRESS' && g.clocks.running === color) {
      return Math.max(0, base - (performance.now() - state.matchAt));
    }
    return base;
  }

  function renderClocks() {
    const g = state.game;
    if (!inMatch()) return;
    const bottom = state.flipped ? 'BLACK' : 'WHITE';
    [['top', otherSide(bottom)], ['bottom', bottom]].forEach(([pos, color]) => {
      const ms = clockMs(color);
      const c = el.clock[pos];
      c.textContent = ms === null ? '' : fmtClock(ms);
      const running = g.status === 'IN_PROGRESS' && !!g.clocks && g.clocks.running === color;
      c.classList.toggle('running', running);
      c.classList.toggle('low', ms !== null && ms < 10000 && g.status === 'IN_PROGRESS');
    });
  }

  /** The match, wherever it is kept: on the board now, or put away while you are in another section. */
  const friendsGame = () => {
    const g = state.section === 'friends' ? state.game : (state.stash.friends && state.stash.friends.game);
    return g && g.mode === 'MATCH' ? g : null;
  };
  const yourMove = () => { const g = friendsGame(); return !!g && g.status === 'IN_PROGRESS' && g.turn === g.humanColor; };

  function renderMatch() {
    const g = state.game;
    const match = inMatch();
    const off = !!state.account && state.account.authentication === 'OFF';

    document.title = yourMove() ? '● Your move — Chess' : 'Chess';
    el.bar.top.classList.toggle('hidden', !match);
    el.bar.bottom.classList.toggle('hidden', !match);
    el.friendNew.classList.toggle('hidden', match);
    el.friendLive.classList.toggle('hidden', !match);

    el.btnInvite.disabled = !!state.busy || state.apiUp === false || needsSignIn() || off || matchActive();
    el.friendHint.textContent = off
      ? 'Playing a friend needs sign-in, and this server has it switched off.'
      : needsSignIn()
        ? 'Sign in first, then you can invite a friend.'
        : 'You get a link to send. With a clock, the time starts running once both of you have moved.';
    if (!match) return;

    // who is at the board
    const bottom = state.flipped ? 'BLACK' : 'WHITE';
    [['top', otherSide(bottom)], ['bottom', bottom]].forEach(([pos, color]) => {
      const seat = color === 'WHITE' ? g.white : g.black;
      const mine = color === g.humanColor;
      el.pname[pos].textContent = (seat ? seat.name : 'Waiting for a friend…') + (mine ? ' (you)' : '') + ' · ' + (color === 'WHITE' ? 'White' : 'Black');
      el.dot[pos].className = 'dot' + (!seat ? ' none' : (mine ? state.socketUp : g.opponentConnected) ? ' on' : '');
      el.dot[pos].title = !seat ? '' : ((mine ? state.socketUp : g.opponentConnected) ? 'Connected' : 'Not connected');
    });
    renderClocks();

    const waiting = g.status === 'WAITING';
    const playing = g.status === 'IN_PROGRESS';
    const finished = g.status === 'FINISHED';
    const over = finished || g.status === 'ABORTED';

    el.invite.classList.toggle('hidden', !waiting);
    if (waiting) el.inviteLink.value = location.origin + location.pathname + '#match=' + g.id;

    const tc = g.timeControl;
    const clockText = tc
      ? Math.floor(tc.initialSeconds / 60) + (tc.initialSeconds % 60 ? ':' + two(tc.initialSeconds % 60) : '') + ' min' + (tc.incrementSeconds ? ' + ' + tc.incrementSeconds + ' s' : '')
      : 'no clock';
    let info;
    if (waiting) {
      info = 'Send this link to your friend (' + clockText + '). The match starts when they open it.';
    } else if (playing) {
      info = clockText.charAt(0).toUpperCase() + clockText.slice(1) + '.';
      if (tc && g.history.length < 2) info += ' The clocks start once both of you have moved.';
      if (!g.opponentConnected) {
        info += g.canClaimAbandon
          ? ' Your friend has left. You can claim the win.'
          : ' Your friend is not connected. If they do not come back within ' + g.abandonGraceSeconds + ' seconds you can claim the win.';
      }
    } else if (finished) {
      info = 'The match is over. You can look through it with the engine now.';
    } else {
      info = 'The match was cancelled.';
    }
    el.friendInfo.textContent = info;

    const offered = g.drawOffer;
    const theirs = playing && !!offered && offered !== g.humanColor;
    const mine = playing && offered === g.humanColor;
    el.drawOffer.classList.toggle('hidden', !theirs);
    const live_ = state.socketUp;
    el.btnDrawAccept.disabled = !live_;
    el.btnDrawDecline.disabled = !live_;
    el.btnMResign.disabled = !playing || !live_;
    el.btnMDraw.disabled = !playing || !live_ || g.history.length < 2 || mine;
    el.btnMDraw.textContent = mine ? 'Draw offered' : 'Offer draw';
    el.btnMAbort.textContent = waiting ? 'Cancel invitation' : 'Abort';
    el.btnMAbort.disabled = !live_ || !(waiting || (playing && g.history.length < 2));
    el.btnMClaim.classList.toggle('hidden', !(playing && g.canClaimAbandon));
    el.btnMClaim.disabled = !live_;
    el.btnMResign.classList.toggle('hidden', over);
    el.btnMDraw.classList.toggle('hidden', over || waiting);
    el.btnMAbort.classList.toggle('hidden', over);
    el.btnMAnalyse.classList.toggle('hidden', !finished);
    el.btnMAnalyse.disabled = !!state.busy;
    el.btnMLeave.classList.toggle('hidden', !over);
  }

  function wireMatchButtons() {
    el.btnInvite.addEventListener('click', makeMatch);
    el.btnCopy.addEventListener('click', async () => {
      el.inviteLink.select();
      try {
        await navigator.clipboard.writeText(el.inviteLink.value);
        el.btnCopy.textContent = 'Copied';
      } catch (e) {
        document.execCommand('copy');       // older browsers, and pages not served over https
        el.btnCopy.textContent = 'Copied';
      }
      setTimeout(() => { el.btnCopy.textContent = 'Copy link'; }, 1500);
    });
    el.btnMResign.addEventListener('click', () => { if (!settings.onBoard.confirmResign || window.confirm('Resign this match?')) liveSend({ type: 'resign' }); });
    el.btnMDraw.addEventListener('click', () => liveSend({ type: 'offerDraw' }));
    el.btnDrawAccept.addEventListener('click', () => liveSend({ type: 'acceptDraw' }));
    el.btnDrawDecline.addEventListener('click', () => liveSend({ type: 'declineDraw' }));
    el.btnMAbort.addEventListener('click', () => liveSend({ type: 'abort' }));
    el.btnMClaim.addEventListener('click', () => liveSend({ type: 'claimAbandon' }));
    el.btnMLeave.addEventListener('click', () => { leaveMatch(); state.flipped = false; render(); });
    el.btnMAnalyse.addEventListener('click', () => {
      const id = state.game.id;
      setTab('home');
      act('Opening an analysis board', async () => {
        const board = await api.reviewMatch(id);
        document.querySelector('input[name=sbmode][value=play]').checked = true;
        state.flipped = board.humanColor === 'BLACK';
        return board;
      });
    });
  }

  // ---------------------------------------------------------------- daily puzzles
  //
  // The server makes them once a day from your own games, checks every move you try, and only sends the answer once
  // you have solved the puzzle or given up. A puzzle is drawn through the same board as a game: it arrives as a position
  // with the legal moves, and what this page does with it is send the move you try.

  const inPuzzle = () => !!state.game && state.game.mode === 'PUZZLE';
  const KIND_TEXT = {
    MISSED_MATE: 'You missed a forced mate', BLUNDER: 'A blunder', MISTAKE: 'A mistake', INACCURACY: 'An inaccuracy'
  };

  /** A puzzle as the server sent it, shaped like a game so the board can draw it. */
  function puzzleAsGame(p, reveal, fenOverride) {
    return {
      id: 'puzzle:' + p.id, mode: 'PUZZLE', puzzle: p, reveal: reveal || null,
      fen: fenOverride || p.fen, startFen: p.fen, turn: p.turn, humanColor: p.turn,
      legalMoves: p.status === 'NEW' ? p.legalMoves : [], history: [], lines: [], lastEvaluation: null, result: null,
      reasons: [], skillLevel: null, check: false, checkSquare: null, review: null
    };
  }

  function showPuzzle(p, reveal) {
    switchSection('puzzles');
    state.view = null;
    state.selected = null;
    state.notice = null;
    state.hint = p.status === 'NEW' && p.hintFrom ? p.hintFrom : null;
    const first = !inPuzzle() || state.game.puzzle.id !== p.id;
    state.game = puzzleAsGame(p, reveal, reveal ? reveal.solutionFenAfter : null);
    if (first) state.flipped = p.turn === 'BLACK';
    render();
  }

  async function loadPuzzleStatus() {
    try {
      state.puzzles = await api.puzzleStatus();
    } catch (e) {
      // Puzzles need sign-in; with it off, or on any other failure, the box simply stays hidden.
      state.puzzles = null;
    }
    renderPuzzles();
    renderTabs();
  }

  async function nextPuzzle() {
    state.busy = 'Looking for a puzzle';
    state.notice = null;
    render();
    try {
      const p = await api.nextPuzzle();
      state.busy = null;
      if (!p) {
        state.notice = { message: 'No puzzles waiting. New ones are made once a day from the games you have played.', reasons: [] };
        render();
      } else {
        showPuzzle(p, null);
      }
    } catch (e) {
      state.busy = null;
      matchProblem(e);
      render();
    }
  }

  /** The move you tried. The server says whether it solves the puzzle. */
  async function tryPuzzleMove(uci) {
    const g = state.game;
    state.busy = 'Checking';
    state.selected = null;
    state.notice = null;
    render();
    try {
      const r = await api.attemptPuzzle(g.puzzle.id, uci);
      state.busy = null;
      if (!inPuzzle() || state.game.puzzle.id !== g.puzzle.id) { render(); return; }
      const p = Object.assign({}, g.puzzle, { attempts: r.attempts, status: r.status, hintFrom: r.hintFrom });
      if (r.correct) {
        state.hint = null;
        state.game = puzzleAsGame(p, r.reveal, r.reveal.solutionFenAfter);
        loadPuzzleStatus();
      } else {
        state.hint = r.hintFrom || null;
        state.game = puzzleAsGame(p, null, null);
        state.notice = { message: 'Not the best move here. Try another.', reasons: [] };
      }
      render();
    } catch (e) {
      state.busy = null;
      matchProblem(e);
      render();
    }
  }

  async function giveUpPuzzle() {
    const g = state.game;
    state.busy = 'Loading the answer';
    state.notice = null;
    render();
    try {
      const r = await api.giveUpPuzzle(g.puzzle.id);
      state.busy = null;
      if (!inPuzzle() || state.game.puzzle.id !== g.puzzle.id) { render(); return; }
      state.hint = null;
      state.game = puzzleAsGame(r.puzzle, r.reveal, r.reveal.solutionFenAfter);
      loadPuzzleStatus();
      render();
    } catch (e) {
      state.busy = null;
      matchProblem(e);
      render();
    }
  }

  function closePuzzle() {
    state.game = null;
    state.view = null;
    state.hint = null;
    state.flipped = false;
    render();
  }

  function renderPuzzles() {
    const p = state.puzzles;
    const show = !!p && !!state.account && state.account.signedIn;
    if (!show) {
      el.btnPuzzle.disabled = true;
      el.puzzleLive.classList.add('hidden');
      el.puzzleStatus.textContent = !state.account || state.account.authentication === 'OFF'
        ? 'Puzzles are made from your own games, so they need sign-in, and this server has it switched off.'
        : 'Sign in to get a puzzle each day, made from the moves you gave something away with in your own games.';
      return;
    }
    const g = state.game;
    const puzzle = inPuzzle();

    const waiting = p.new === 1 ? '1 puzzle is waiting' : p.new + ' puzzles are waiting';
    const next = new Date(p.nextRunAfter);
    const when = isNaN(next) ? '' : ' New ones come after ' + next.toLocaleString([], { weekday: 'short', hour: '2-digit', minute: '2-digit' }) + '.';
    el.puzzleStatus.textContent = waiting + ' (' + p.solved + ' solved so far).' + when + ' They are made once a day from your own games: where you played an inaccuracy, a mistake, a blunder, or missed a forced mate.';

    const finished = puzzle && g.puzzle.status !== 'NEW';
    el.btnPuzzle.textContent = finished ? 'Next puzzle' : puzzle ? 'Skip to the next puzzle' : 'Solve a puzzle';
    el.btnPuzzle.disabled = !!state.busy || state.apiUp === false || (!puzzle && p.new === 0);
    el.btnPuzzle.title = !puzzle && p.new === 0 ? 'Nothing to solve yet.' : '';
    el.puzzleLive.classList.toggle('hidden', !puzzle);
    if (!puzzle) return;

    const pz = g.puzzle;
    el.puzzleKind.textContent = KIND_TEXT[pz.kind] || pz.kind;
    el.puzzleKind.className = 'badge ' + pz.kind;
    el.puzzleWhere.textContent = (pz.source.kind === 'MATCH' ? 'Game with a friend' : 'Game against Stockfish') + ', ' + pz.gameDate;
    const side = pz.turn === 'WHITE' ? 'White' : 'Black';
    if (pz.status === 'NEW') {
      el.puzzleText.textContent = 'Here, as ' + side + ', you played ' + pz.playedSan + '. Find a better move.';
      el.puzzleHint.textContent = pz.hintFrom
        ? 'Hint: the move starts from the piece on ' + pz.hintFrom + '.'
        : (pz.attempts ? pz.attempts + ' wrong ' + (pz.attempts === 1 ? 'try' : 'tries') + ' so far.' : 'Click or drag a piece. You can try as many moves as you like.');
    } else {
      const r = g.reveal;
      const verb = pz.status === 'SOLVED' ? 'Solved in ' + pz.attempts + (pz.attempts === 1 ? ' try' : ' tries') + '. ' : '';
      el.puzzleText.textContent = verb + 'You played ' + pz.playedSan + ', which gave away about ' + (r.lossCp >= 10000 ? 'a forced mate' : (r.lossCp / 100).toFixed(1) + ' pawns') + '. The best move was ' + r.solutionSan + '.';
      el.puzzleHint.textContent = r.lineSan.length > 1 ? 'Best line: ' + r.lineSan.join(' ') : '';
    }
    el.btnPuzzleGiveUp.classList.toggle('hidden', pz.status !== 'NEW');
    el.btnPuzzleGiveUp.disabled = !!state.busy;
  }

  // ---------------------------------------------------------------- lessons
  //
  // One finished game at a time: each move of yours that gave something away, on the board, with the reasons the coach
  // recorded. The server sends every position and the legal moves; this page only chooses which one to draw.

  const inLesson = () => !!state.game && state.game.mode === 'LESSON';
  const STANDING_TEXT = { WINNING: 'winning', LEVEL: 'level', LOSING: 'losing' };

  async function loadLessons() {
    if (!state.apiUp || !state.account || !state.account.signedIn) { renderLessons(); return; }
    state.lessonsError = null;
    try {
      state.lessons = (await api.coachLessons()).games;
    } catch (e) {
      state.lessonsError = e instanceof ApiError ? e.message : 'Could not load.';
    }
    renderLessons();
  }

  async function openLesson(game) {
    if (state.busy) return;
    state.busy = 'Opening the lesson';
    state.notice = null;
    render();
    try {
      const data = await api.coachLesson(game.kind, game.id);
      state.busy = null;
      if (state.section !== 'lessons') { render(); return; }
      if (!data.moments.length) {
        state.notice = { message: 'None of your moves in this game gave enough away to make a lesson of.', reasons: [] };
        render();
        return;
      }
      state.lesson = { data, index: 0, tried: null };
      state.flipped = data.moments[0].side === 'BLACK';
      // Start at the move that turned the game, when there is one.
      showMoment(Math.max(0, data.moments.findIndex((m) => m.ply === data.turningPly)), 'before');
    } catch (e) {
      state.busy = null;
      matchProblem(e);
      render();
    }
  }

  /** Puts one position of a moment on the board: 'before' the move, after what was 'played', or after the 'best' move. */
  function showMoment(index, shows) {
    const l = state.lesson;
    if (index !== l.index) l.tried = null;
    l.index = index;
    const m = l.data.moments[index];
    const before = shows === 'before';
    state.selected = null;
    state.notice = null;
    state.view = null;
    closePromotion();
    state.game = {
      id: 'lesson:' + l.data.id + ':' + m.ply, mode: 'LESSON', shows,
      fen: before ? m.fen : shows === 'played' ? m.fenAfter : m.bestFenAfter, startFen: m.fen,
      mark: shows === 'played' ? m.uci : shows === 'best' ? m.bestUci : null,
      turn: m.side, humanColor: m.side, legalMoves: before ? m.legalMoves : [],
      history: [], lines: [], lastEvaluation: null, result: null, reasons: [], skillLevel: null,
      check: false, checkSquare: null, review: null
    };
    render();
  }

  /** A move tried on a lesson's board. The coach kept one better move; anything else is only "not that one". */
  function tryLessonMove(uci) {
    const l = state.lesson;
    const m = l.data.moments[l.index];
    state.selected = null;
    dropped = null;
    if (uci === m.bestUci) {
      l.tried = { right: true };
      showMoment(l.index, 'best');
      return;
    }
    l.tried = { right: false, again: uci === m.uci };
    render();
  }

  function closeLesson() {
    state.lesson = null;
    state.game = null;
    state.view = null;
    state.flipped = false;
    state.notice = null;
    render();
    loadLessons();
  }

  function renderLessons() {
    const status = $('lesson-status');
    const list = $('lesson-list');
    const live = $('lesson-live');
    list.replaceChildren();
    live.replaceChildren();
    const signedIn = !!state.account && state.account.signedIn;
    const open = signedIn && !!state.lesson && inLesson();
    live.classList.toggle('hidden', !open);
    if (!signedIn) {
      status.textContent = 'Lessons come from your own games, so they need sign-in.';
      return;
    }
    if (open) { status.textContent = ''; drawMoment(live); return; }
    if (state.lessonsError) { status.textContent = state.lessonsError; return; }
    if (!state.lessons) { status.textContent = 'Looking at your finished games…'; return; }
    status.textContent = state.lessons.length
      ? 'Choose a game. Lessons show your moves that gave something away.'
      : 'No analysed games yet. Finish a game, or import one on the Coach tab, and the coach’s worker will analyse it.';
    state.lessons.forEach((g) => {
      const b = node('button');
      b.type = 'button';
      b.disabled = !!state.busy;
      const when = new Date(g.playedAt).toLocaleDateString([], { day: 'numeric', month: 'short', year: 'numeric' });
      const who = g.against === 'IMPORTED' ? 'imported game' : 'against ' + (OPPONENT_NAMES[g.against] || g.against);
      b.appendChild(node('span', null, when + ' · ' + who + (g.yourSide === 'both' ? '' : ' · as ' + g.yourSide)));
      b.appendChild(node('span', 'small', plural(g.blunders, 'blunder') + ', ' + plural(g.mistakes, 'mistake') + ', ' + plural(g.inaccuracies, 'inaccuracy', 'inaccuracies')));
      if (g.turningPoint) b.appendChild(node('span', 'small turning', 'Turned on ' + plyLabel(g.turningPoint.ply) + ' ' + g.turningPoint.san));
      b.addEventListener('click', () => openLesson(g));
      list.appendChild(b);
    });
  }

  const plural = (n, one, many) => n + ' ' + (n === 1 ? one : many || one + 's');
  /** "12." or "12..." for the n-th half move of a game that began with White. */
  const plyLabel = (ply) => Math.ceil(ply / 2) + (ply % 2 ? '.' : '...');

  function drawMoment(box) {
    const l = state.lesson;
    const m = l.data.moments[l.index];
    const shows = state.game.shows;
    const move = m.moveNumber + (m.side === 'WHITE' ? '. ' : '... ');
    const solved = shows === 'best' || (l.tried && l.tried.right);
    const button = (text, act, disabled, cls) => {
      const b = node('button', cls, text);
      b.type = 'button';
      b.disabled = !!disabled;
      b.addEventListener('click', act);
      return b;
    };
    const title = node('div', 'puzzle-title');
    title.append(node('span', 'badge ' + m.grade, m.grade), node('span', null, ' ' + move + m.san));
    box.appendChild(title);
    box.appendChild(node('p', 'hint', 'Moment ' + (l.index + 1) + ' of ' + l.data.moments.length + ' · ' + m.phase.toLowerCase()));
    if (m.ply === l.data.turningPly) box.appendChild(node('p', 'turning', 'This move turned the game.'));
    box.appendChild(node('p', null, 'Before it the position was ' + STANDING_TEXT[m.standingBefore] + ' for you (' + m.winBefore + '% chance). After it: ' +
      STANDING_TEXT[m.standingAfter] + ' (' + m.winAfter + '%).'));

    if (l.tried && !l.tried.right) {
      box.appendChild(node('p', 'hint warn', l.tried.again ? 'That is the move you played. Try another.' : 'Not the engine’s choice. Try again, or show the better move.'));
    }
    if (solved) {
      box.appendChild(node('p', null, (l.tried && l.tried.right ? 'You found it. ' : '') + 'The better move was ' + move + m.bestSan + '.'));
    }
    // The reasons name the better move, so those about it wait until it is shown.
    const reasons = m.tags.filter((t) => solved || t.role === 'ALLOWED');
    if (reasons.length) {
      const ul = node('ul');
      reasons.forEach((t) => {
        const lead = t.role === 'ALLOWED' ? 'After your move: ' : 'In the better move: ';
        const facts = t.basis.map((f) => ' ' + f.charAt(0).toUpperCase() + f.slice(1) + '.').join('');
        ul.appendChild(node('li', null, lead + t.title + '.' + facts));
      });
      box.appendChild(ul);
    } else if (solved) {
      box.appendChild(node('p', 'hint', 'The coach’s rules found no single reason for this one.'));
    }

    const tools = node('div', 'buttons');
    tools.append(
      button('Show my move', () => showMoment(l.index, 'played'), shows === 'played'),
      button('Show better move', () => showMoment(l.index, 'best'), shows === 'best' || !m.bestFenAfter),
      button('Try it again', () => { l.tried = null; showMoment(l.index, 'before'); }, shows === 'before' && !l.tried),
      button('All games', closeLesson),
      button('Previous moment', () => showMoment(l.index - 1, 'before'), l.index === 0),
      button('Next moment', () => showMoment(l.index + 1, 'before'), l.index === l.data.moments.length - 1, 'primary')
    );
    box.appendChild(tools);
  }

  // ---------------------------------------------------------------- sections: Home, Friends, Puzzles, Settings
  //
  // Home (the computer), Friends (a match) and Puzzles each own the board while they are open. Leaving one puts its board
  // away exactly as it was and brings back the one you open, so a match goes on while you solve a puzzle. Settings has no
  // board of its own: the one you were looking at is kept until you come back.

  /** Hands the board to another section. `state.game` is only ever the board of `state.section`. */
  function switchSection(name) {
    if (name === state.section) return;
    clearTimeout(stepTimer);
    state.stepping = false;
    state.pending = null;
    state.stash[state.section] = { game: state.game, view: state.view, flipped: state.flipped, hint: state.hint };
    const back = state.stash[name] || { game: null, view: null, flipped: false, hint: null };
    delete state.stash[name];
    state.game = back.game;
    state.view = back.view;
    state.flipped = back.flipped;
    state.hint = back.hint;
    state.section = name;
    state.selected = null;
    state.notice = null;
    state.flights = [];
    closePromotion();
    if (name === 'home' && state.game) syncEditor();
    scheduleReviewPoll();
  }

  function setTab(name) {
    if (!TABS.includes(name)) return;
    if (!PAGE_TABS.includes(name)) switchSection(name);
    state.tab = name;
    savePref('chess.tab', name);
    render();
    if (name === 'coach') loadCoach();
    if (name === 'lessons') loadLessons();
    window.scrollTo(0, 0);
  }

  function renderTabs() {
    document.body.dataset.tab = state.tab;
    el.tabs.querySelectorAll('.tab').forEach((t) => {
      const on = t.dataset.tab === state.tab;
      t.setAttribute('aria-selected', on ? 'true' : 'false');
      t.tabIndex = on ? 0 : -1;
    });
    // Friends pulses when it is your move in a match you are not looking at; Puzzles counts what is waiting.
    el.dotFriends.classList.toggle('hidden', !(yourMove() && state.tab !== 'friends'));
    const waiting = state.puzzles && state.account && state.account.signedIn ? state.puzzles.new : 0;
    el.countPuzzles.textContent = waiting;
    el.countPuzzles.classList.toggle('hidden', !waiting || state.tab === 'puzzles');
  }

  function wireTabs() {
    el.tabs.addEventListener('click', (e) => {
      const t = e.target.closest('.tab');
      if (t) setTab(t.dataset.tab);
    });
    el.tabs.addEventListener('keydown', (e) => {
      if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') return;
      const at = TABS.indexOf(state.tab);
      const next = TABS[(at + (e.key === 'ArrowRight' ? 1 : TABS.length - 1)) % TABS.length];
      setTab(next);
      $('tab-' + next).focus();
      e.preventDefault();
    });
  }


  // ---------------------------------------------------------------- Coach
  // Shows what the coach worked out (see /api-docs). Every number is drawn with how many games it rests on and, where the server
  // gave one, its interval. Nothing is computed here, and a number the server withheld is not guessed.

  const OPPONENT_NAMES = {
    HUMAN: 'people', BOT_EASY: 'the computer, levels 0–6', BOT_MID: 'the computer, levels 7–13',
    BOT_HARD: 'the computer, levels 14–20', BOT: 'the computer',
    IMPORTED: 'imported games (opponents unknown)'
  };
  const STATE_CHIPS = {
    EMERGING: ['new lately', 'act'], PERSISTENT: ['keeps happening', 'act'], IMPROVING: ['getting better', 'good'],
    SITUATIONAL: ['in one phase', 'act'], RESOLVED: ['resolved', 'good'], NO_TREND: ['direction unclear', 'act'],
    NO_WEAKNESS: ['no pattern', ''], INSUFFICIENT_DATA: ['not enough games yet', '']
  };
  const pct = (x, digits) => (x * 100).toFixed(digits === undefined ? 1 : digits) + '%';
  const range = (i, f) => (i ? f(i.low) + ' and ' + f(i.high) : null);
  const METRIC_FORMAT = {
    pctShare: (v) => pct(v),
    points: (v) => (v >= 0 ? '+' : '−') + Math.abs(v * 100).toFixed(1) + ' points',
    number: (v) => v.toFixed(1),
    seconds: (v) => v.toFixed(1) + ' s',
    ply: (v) => 'half move ' + v.toFixed(0)
  };
  const METRIC_KIND = {
    scoreAsWhite: 'pctShare', scoreAsBlack: 'pctShare', conversion: 'pctShare', resilience: 'pctShare',
    sharpFailureRate: 'pctShare', quietFailureRate: 'pctShare', queensOffShare: 'pctShare', castledShare: 'pctShare',
    sharpMinusQuiet: 'points', queensOffPly: 'ply', capturesPerGame: 'number', castledOnMove: 'number',
    gameLength: 'number', accuracy: 'number', thinkSeconds: 'seconds'
  };

  function node(tag, cls, text) {
    const n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text !== undefined && text !== null) n.textContent = text;
    return n;
  }

  /** A rate drawn on a 0 to 100% line, with its interval and the reference it is compared with. */
  function rateBar(rate, interval, reference) {
    // The line runs from 0 to a little past the largest thing drawn on it, so a small rate is not squeezed against the left edge.
    const top = Math.min(1, Math.max(0.1, (interval ? interval.high : 0) * 1.25, (rate || 0) * 1.25, (reference || 0) * 1.25));
    const at = (v) => Math.min(100, (v / top) * 100);
    const bar = node('div', 'bar');
    bar.title = 'The line runs from 0% to ' + pct(top, 0);
    bar.setAttribute('aria-hidden', 'true');
    if (interval) {
      const span = node('div', 'span');
      span.style.left = at(interval.low) + '%';
      span.style.width = Math.max(0.5, at(interval.high) - at(interval.low)) + '%';
      bar.appendChild(span);
    }
    if (rate !== null && rate !== undefined) {
      const dot = node('div', 'dot');
      dot.style.left = at(rate) + '%';
      bar.appendChild(dot);
    }
    if (reference !== null && reference !== undefined) {
      const ref = node('div', 'ref');
      ref.style.left = at(reference) + '%';
      ref.title = 'The rate it is compared with';
      bar.appendChild(ref);
    }
    return bar;
  }

  function weaknessCard(w) {
    const card = node('div', 'card');
    const h = node('h4', null, w.title);
    const chip = STATE_CHIPS[w.state] || [w.state, ''];
    const c = node('span', 'chip ' + chip[1], chip[0]);
    c.title = w.stateMeaning;
    h.appendChild(c);
    if (w.phase) h.appendChild(node('span', 'chip', 'in the ' + w.phase.toLowerCase()));
    card.appendChild(h);
    card.appendChild(node('div', 'small', 'Against ' + OPPONENT_NAMES[w.opponent]));
    if (w.rate !== null && w.rate !== undefined) {
      const text = 'Went wrong ' + w.failures + ' of ' + w.opportunities + ' times (' + pct(w.rate, 0) + '), in ' + w.failingGames +
        ' of ' + w.games + ' games' + (w.interval ? '; the true rate is probably between ' + range(w.interval, (v) => pct(v, 0)) : '') + '.';
      card.appendChild(node('p', null, text));
      card.appendChild(rateBar(w.rate, w.interval, w.reference.rate));
      const ref = node('div', 'small', (w.reference.provisional
        ? 'Dashed line: a placeholder of ' + pct(w.reference.rate, 0) + ' that has not been measured, because too few other people have played yet. It does not mean you are worse than most.'
        : 'Dashed line: other people’s rate, ' + pct(w.reference.rate, 0) + ' (' + w.reference.people + ' people).'));
      card.appendChild(ref);
    }
    (w.reasons || []).forEach((r) => card.appendChild(node('div', 'small', r)));
    if (w.opportunities >= 1 && w.impact > 0) {
      card.appendChild(node('div', 'small', 'Costs about ' + w.impact.toFixed(1) + ' points of winning chances per game.'));
    }
    if (w.caution) card.appendChild(node('div', 'caution', w.caution));
    if (w.state !== 'INSUFFICIENT_DATA' && w.state !== 'NO_WEAKNESS') {
      const actions = node('div', 'actions');
      const btn = node('button', null, 'Show my moves');
      btn.type = 'button';
      const out = node('div');
      btn.addEventListener('click', () => showExamples(w, btn, out));
      actions.appendChild(btn);
      card.append(actions, out);
    }
    return card;
  }

  async function showExamples(w, btn, out) {
    btn.disabled = true;
    out.textContent = '';
    try {
      const d = await api.coachCategory(w.category, w.opponent);
      const one = (d.byOpponent || [])[0];
      const list = node('ul', 'examples');
      ((one && one.examples) || []).forEach((e) => {
        const best = e.bestSan ? ', the engine preferred ' + e.bestSan : '';
        list.appendChild(node('li', null, 'Move ' + Math.ceil(e.ply / 2) + (e.ply % 2 ? '' : ' (Black)') + ': you played ' + e.san + best +
          ' (gave away ' + (e.cpLoss / 100).toFixed(1) + ' pawns), game ' + e.id.slice(0, 8) + ', ' + e.playedAt.slice(0, 10) + '.'));
      });
      out.appendChild(list.children.length ? list : node('div', 'small', 'No example can be shown: the failures here were not explained by a rule.'));
      out.appendChild(node('div', 'small', d.definition));
    } catch (e) {
      out.appendChild(node('div', 'small', e instanceof ApiError ? e.message : 'Could not load.'));
    }
    btn.disabled = false;
  }

  function accuracyCard(a) {
    const card = node('div', 'card');
    card.appendChild(node('h4', null, 'Against ' + OPPONENT_NAMES[a.opponent]));
    if (a.mistakeRate === null || a.mistakeRate === undefined) {
      card.appendChild(node('div', 'small', 'Too few moves to say.'));
      return card;
    }
    card.appendChild(node('div', 'big', pct(a.mistakeRate)));
    card.appendChild(node('div', 'small', 'of your ' + a.moves + ' moves in ' + a.games + ' games gave away real ground' +
      (a.interval ? ' (probably between ' + range(a.interval, (v) => pct(v)) + ')' : '') + '.'));
    card.appendChild(rateBar(a.mistakeRate, a.interval, null));
    const r = a.last30Days, e = a.previous60Days;
    if (r.rate !== null && e.rate !== null && r.opportunities >= 10 && e.opportunities >= 10) {
      const verdict = a.clearlyDifferent ? (r.rate < e.rate ? ' Clearly better lately.' : ' Clearly worse lately.') : ' Not clearly different.';
      card.appendChild(node('div', 'small', 'Last 30 days: ' + pct(r.rate) + ' of ' + r.opportunities + ' moves. The 60 before: ' + pct(e.rate) + ' of ' + e.opportunities + '.' + verdict));
    } else {
      card.appendChild(node('div', 'small', 'Too little in the last 30 days, or before it, to compare.'));
    }
    if (a.accuracyFigure !== null && a.accuracyFigure !== undefined) {
      card.appendChild(node('div', 'small', 'Average accuracy figure: ' + a.accuracyFigure.toFixed(1) + ' out of 100 (not comparable with other sites).'));
    }
    return card;
  }

  function styleBlock(s) {
    const box = node('div', 'card');
    box.appendChild(node('h4', null, 'Against ' + OPPONENT_NAMES[s.opponent] + ' · ' + s.games + ' games'));
    box.appendChild(node('div', 'small', 'As White: ' + s.asWhite.wins + ' won, ' + s.asWhite.draws + ' drawn, ' + s.asWhite.losses + ' lost. As Black: ' +
      s.asBlack.wins + ' won, ' + s.asBlack.draws + ' drawn, ' + s.asBlack.losses + ' lost.'));
    const table = node('table');
    const head = node('tr');
    ['', 'Value', 'Games or moves'].forEach((t, i) => { const th = node('th', i ? 'num' : null, t); head.appendChild(th); });
    table.appendChild(head);
    s.metrics.forEach((m) => {
      const row = node('tr');
      const name = node('td', null, m.title);
      name.title = m.definition;
      const kind = METRIC_KIND[m.key] || 'number';
      const value = node('td', 'num');
      if (m.enough) {
        value.textContent = METRIC_FORMAT[kind](m.value);
        if (m.interval) {
          const fmt = (v) => (kind === 'pctShare' ? pct(v, 0) : METRIC_FORMAT[kind](v));
          value.title = 'Probably between ' + fmt(m.interval.low) + ' and ' + fmt(m.interval.high);
        }
      } else {
        value.textContent = 'not enough yet';
      }
      row.append(name, value, node('td', 'num', String(m.n)));
      table.appendChild(row);
    });
    box.appendChild(table);
    const firsts = (title, list) => list.length
      ? node('div', 'small', title + list.map((t) => t.move + ' ×' + t.games).join(', '))
      : null;
    [firsts('Your first move as White: ', s.openingAsWhite), firsts('As Black: ', s.openingAsBlack)].forEach((n) => { if (n) box.appendChild(n); });
    return box;
  }

  async function loadCoach() {
    if (!state.apiUp || !state.account || !state.account.signedIn) { renderCoach(); return; }
    state.coach = { loading: true };
    renderCoach();
    try {
      state.coach = { overview: await api.coachOverview(), all: null, imports: null };
      if (state.coach.overview.enabled) {
        try { state.coach.imports = await api.coachImports(); } catch (e) { /* the box then says it could not be read */ }
        try { state.coach.plan = await api.coachPlan(); } catch (e) { /* the box then says it could not be read */ }
      }
    } catch (e) {
      state.coach = { error: e instanceof ApiError ? e.message : 'Could not load.' };
    }
    renderCoach();
  }

  function renderCoach() {
    if (state.tab !== 'coach') return;
    const body = $('coach-body');
    const status = $('coach-status');
    body.textContent = '';
    const c = state.coach;
    if (!state.account || !state.account.signedIn) {
      status.textContent = 'The coach follows your own games.';
      body.appendChild(node('div', 'box empty', needsSignIn() ? 'Sign in to see what the coach has made of your games.' : 'The coach needs sign-in, and this server is running with it off.'));
      return;
    }
    if (!c || c.loading) { status.textContent = 'Looking at your finished games…'; return; }
    if (c.error) { status.textContent = 'The coach could not be reached.'; body.appendChild(node('div', 'box empty', c.error)); return; }
    const o = c.overview;
    if (!o.enabled) { status.textContent = 'The coach is not running.'; body.appendChild(node('div', 'box empty', o.reason)); return; }
    const g = o.games;
    status.textContent = 'Based on ' + g.analysed + ' analysed games of the last 90 days' +
      (g.waiting ? ', ' + g.waiting + ' more waiting for the coach’s worker' : '') + '. Only games finished in the last 30 days are looked at, so this builds up as you play.';
    if (!g.analysed) {
      body.appendChild(node('div', 'box empty', 'Nothing analysed yet. Finish a game against a person or the computer, or import games below, and the coach’s worker will pick them up.'));
      body.appendChild(importBox(c));
      return;
    }
    const section = (title, hint) => {
      const box = node('section', 'box');
      box.appendChild(node('h3', 'box-title', title));
      if (hint) box.appendChild(node('p', 'hint', hint));
      body.appendChild(box);
      return box;
    };

    const acc = section('How accurate you are', 'The share of your moves that gave away at least half a pawn and a real part of your winning chances, kept apart by who you played.');
    const ag = node('div', 'grid');
    o.accuracy.forEach((a) => ag.appendChild(accuracyCard(a)));
    acc.appendChild(ag);

    const top = section('What costs you most', 'Mistakes you repeat, strongest first. A pattern needs at least 20 chances, 5 mistakes in 4 different games, and has to stand out from chance.');
    if (o.topWeaknesses.length) {
      const grid = node('div', 'grid');
      o.topWeaknesses.forEach((w) => grid.appendChild(weaknessCard(w)));
      top.appendChild(grid);
    } else {
      top.appendChild(node('div', 'empty', 'No pattern yet. That can mean there is none, or only that there are not enough games to see one.'));
    }
    const more = node('div', 'actions');
    const toggle = node('button', null, c.all ? 'Hide the rest' : 'Show every category');
    toggle.type = 'button';
    toggle.addEventListener('click', async () => {
      if (c.all) { c.all = null; renderCoach(); return; }
      toggle.disabled = true;
      try { c.all = (await api.coachWeaknesses('all')).weaknesses; } catch (e) { c.all = []; }
      renderCoach();
    });
    more.appendChild(toggle);
    top.appendChild(more);
    if (c.all) {
      const table = node('table');
      const head = node('tr');
      ['Category', 'Against', 'Mistakes', 'Chances', 'State'].forEach((t, i) => head.appendChild(node('th', i > 1 && i < 4 ? 'num' : null, t)));
      table.appendChild(head);
      c.all.forEach((w) => {
        const row = node('tr');
        row.append(node('td', null, w.title + (w.phase ? ' (' + w.phase.toLowerCase() + ')' : '')), node('td', null, OPPONENT_NAMES[w.opponent]),
          node('td', 'num', String(w.failures)), node('td', 'num', String(w.opportunities)), node('td', null, (STATE_CHIPS[w.state] || [w.state])[0]));
        table.appendChild(row);
      });
      top.appendChild(table);
    }

    body.appendChild(planBox(c));

    if (o.improving.length) {
      const sec = section('Getting better', 'Patterns that were there and have eased, or gone.');
      const grid = node('div', 'grid');
      o.improving.forEach((w) => grid.appendChild(weaknessCard(w)));
      sec.appendChild(grid);
    }
    const strong = section('Where you are strong', o.strengthsNote);
    if (o.strengths.length) {
      const grid = node('div', 'grid');
      o.strengths.forEach((w) => grid.appendChild(weaknessCard(w)));
      strong.appendChild(grid);
    } else {
      strong.appendChild(node('div', 'empty', 'Nothing is called a strength yet: that needs other people’s rates to compare with, and there are not enough of them.'));
    }

    const style = section('How you play', 'Descriptions, not advice. Hover a name for its exact definition and a value for its likely range. Nothing is shown from fewer than 10 games.');
    const sg = node('div', 'grid');
    o.style.forEach((s) => sg.appendChild(styleBlock(s)));
    style.appendChild(sg);
    body.appendChild(importBox(c));
  }

  /** One thing the plan works on: what it is, and the rate before the plan beside the rate since, with the caveat that goes with both. */
  function focusCard(f) {
    const card = node('div', 'card');
    const chip = STATE_CHIPS[f.state] || [f.state, ''];
    const h = node('h4', null, f.title || f.category);
    h.appendChild(node('span', 'chip ' + chip[1], chip[0]));
    card.appendChild(h);
    card.appendChild(node('div', 'small', 'Against ' + (OPPONENT_NAMES[f.opponent] || f.opponent) + (f.phase ? ' · in the ' + f.phase.toLowerCase() : '') +
      ' · costs about ' + f.impact.toFixed(1) + ' points of winning chances per game'));
    const rate = (r) => (r.opportunities ? r.failures + ' of ' + r.opportunities + ' chances (' + pct(r.rate) +
      (r.interval ? ', likely between ' + pct(r.interval.low) + ' and ' + pct(r.interval.high) : '') + ')' : 'no chances yet');
    card.appendChild(node('div', 'small', 'Before the plan: ' + rate(f.change.before)));
    card.appendChild(node('div', 'small', 'Since the plan began: ' + rate(f.change.since)));
    card.appendChild(node('p', null, f.change.text));
    card.appendChild(node('div', 'small', f.change.notCausal));
    return card;
  }

  /** Looks at one of your puzzles, in the Puzzles tab. */
  async function openPuzzle(id) {
    try {
      const p = await api.getPuzzle(id);
      setTab('puzzles');
      showPuzzle(p, null);
    } catch (e) {
      matchProblem(e);
      render();
    }
  }

  async function reloadPlan() {
    try { state.coach.plan = await api.coachPlan(); } catch (e) { /* keeps what was shown */ }
    renderCoach();
  }

  /** The week's plan: what it works on, then the items with how far each is. Done and counts come from the server. */
  function planBox(c) {
    const box = node('section', 'box');
    box.appendChild(node('h3', 'box-title', 'Your plan for the week'));
    const pl = c.plan;
    if (!pl) { box.appendChild(node('p', 'hint', 'The plan could not be loaded just now.')); return box; }
    if (!pl.plan) { box.appendChild(node('p', 'hint', pl.reason)); return box; }
    const p = pl.plan;
    box.appendChild(node('p', 'hint', 'Week of ' + p.weekStart + ' to ' + p.weekEnd + '. Chosen by fixed rules from what costs you most. ' +
      'The coach does not know which exercise helps you most; it shows what changed, not why.'));
    p.notes.forEach((n) => box.appendChild(node('p', 'caution', n)));
    const grid = node('div', 'grid');
    p.focus.forEach((f) => grid.appendChild(focusCard(f)));
    box.appendChild(grid);

    const list = node('div', 'plan-items');
    p.items.forEach((it) => {
      const row = node('div', 'plan-item ' + it.status.toLowerCase());
      const mark = it.status === 'DONE' ? '✓' : it.status === 'SKIPPED' ? '–' : '○';
      row.appendChild(node('span', 'plan-mark', mark));
      const main = node('div', 'plan-main');
      main.appendChild(node('div', null, it.text));
      main.appendChild(node('div', 'small', it.automatic
        ? it.progress + ' of ' + it.target + ' · counted by the coach'
        : 'Ticked by you: nothing can see you look at your moves'));
      if (it.kind === 'REVIEW' && it.moves.length) {
        const ul = node('ul', 'examples');
        it.moves.forEach((m) => ul.appendChild(node('li', null, m.kind + ' game ' + m.id.slice(0, 8) + ', half move ' + m.ply + ': you played ' + m.san +
          (m.bestSan ? ', the engine preferred ' + m.bestSan : '') + ' (' + m.grade.toLowerCase() + ', ' + (m.cpLoss / 100).toFixed(1) + ' pawns)')));
        main.appendChild(ul);
      }
      const actions = node('div', 'actions');
      const act = (label, fn) => {
        const b = node('button', null, label);
        b.type = 'button';
        b.addEventListener('click', async () => { b.disabled = true; try { await fn(); } catch (e) { /* shown again on reload */ } });
        actions.appendChild(b);
      };
      if (it.kind === 'PUZZLES' && it.status === 'OPEN' && it.puzzleIds.length) act('Solve one', () => openPuzzle(it.puzzleIds[0]));
      if (it.kind === 'REVIEW' && it.status !== 'DONE') act('Mark done', async () => { await api.planDone(it.id); await reloadPlan(); });
      if (it.status === 'OPEN') act('Skip', async () => { await api.planSkip(it.id); await reloadPlan(); });
      main.appendChild(actions);
      row.appendChild(main);
      list.appendChild(row);
    });
    box.appendChild(list);
    return box;
  }

  /** Games brought from elsewhere: a PGN pasted or chosen, who the person was, what became of each game, and the list to delete from. */
  function importBox(c) {
    const draft = state.coachDraft || (state.coachDraft = { pgn: '', by: 'name', name: '', result: null, busy: false, error: null });
    const imp = c.imports;
    const box = node('section', 'box');
    box.appendChild(node('h3', 'box-title', 'Import your own games'));
    box.appendChild(node('p', 'hint',
      'Paste a PGN or choose a .pgn file. Each move is checked against the rules, so a game with an illegal move is refused with the reason. ' +
      'Games played within the last ' + (imp ? imp.importWindowDays : 90) + ' days are kept' + (imp ? ' (up to ' + imp.limit + ')' : '') +
      '. Their opponents are unknown, so the coach counts them as their own kind and never mixes them with games against people or the computer. ' +
      'The dates are taken from the file as written, and a file has no thinking times.'));

    const text = node('textarea');
    text.rows = 8;
    text.spellcheck = false;
    text.placeholder = '[Event "Casual"]\n[White "you"]\n[Black "them"]\n[Date "2026.12.01"]\n[Result "1-0"]\n\n1. e4 e5 2. Nf3 …';
    text.value = draft.pgn;
    text.setAttribute('aria-label', 'PGN text');
    text.addEventListener('input', () => { draft.pgn = text.value; });
    box.appendChild(text);

    const file = node('input');
    file.type = 'file';
    file.accept = '.pgn,text/plain';
    file.setAttribute('aria-label', 'Choose a PGN file');
    file.addEventListener('change', async () => {
      const f = file.files && file.files[0];
      if (!f) return;
      if (f.size > 900000) { draft.error = 'That file is larger than 900 kB. Send fewer games at a time.'; renderCoach(); return; }
      draft.pgn = await f.text();
      draft.error = null;
      renderCoach();
    });

    const by = node('select');
    [['name', 'I played under the name'], ['white', 'I was White in all of them'], ['black', 'I was Black in all of them']].forEach(([v, t]) => {
      const o = node('option', null, t);
      o.value = v;
      by.appendChild(o);
    });
    by.value = draft.by;
    by.setAttribute('aria-label', 'Which player you were');
    const name = node('input');
    name.type = 'text';
    name.maxLength = 100;
    name.placeholder = 'the name in the White/Black tag';
    name.value = draft.name;
    name.setAttribute('aria-label', 'Your name in the file');
    name.hidden = draft.by !== 'name';
    name.addEventListener('input', () => { draft.name = name.value; });
    by.addEventListener('change', () => { draft.by = by.value; name.hidden = by.value !== 'name'; });

    const go = node('button', null, draft.busy ? 'Importing…' : 'Import');
    go.type = 'button';
    go.disabled = draft.busy;
    go.addEventListener('click', async () => {
      draft.error = null;
      if (!draft.pgn.trim()) { draft.error = 'Paste a game or choose a file first.'; renderCoach(); return; }
      if (draft.by === 'name' && !draft.name.trim()) { draft.error = 'Say which name you played under, or that you were White or Black.'; renderCoach(); return; }
      draft.busy = true;
      renderCoach();
      try {
        draft.result = await api.importGames(draft.by === 'name' ? { pgn: draft.pgn, asName: draft.name.trim() } : { pgn: draft.pgn, asColor: draft.by });
        if (draft.result.imported) draft.pgn = '';
      } catch (e) {
        draft.result = null;
        draft.error = e instanceof ApiError ? e.message + (e.body && e.body.reasons ? ' ' + e.body.reasons.join(' ') : '') : 'Could not import.';
      }
      draft.busy = false;
      await loadCoach();
    });
    const row = node('div', 'actions');
    row.append(file, by, name, go);
    box.appendChild(row);

    if (draft.error) box.appendChild(node('p', 'caution', draft.error));
    const r = draft.result;
    if (r) {
      box.appendChild(node('p', 'small', 'Imported ' + r.imported + ', already kept ' + r.duplicates + ', refused ' + r.refused + '. ' +
        (r.imported ? 'The coach’s worker will analyse them in the background; they count once it has.' : '')));
      const refused = r.results.filter((g) => g.status === 'refused');
      if (refused.length) {
        const ul = node('ul', 'examples');
        refused.slice(0, 20).forEach((g) => ul.appendChild(node('li', null, g.reason)));
        if (refused.length > 20) ul.appendChild(node('li', null, 'and ' + (refused.length - 20) + ' more.'));
        box.appendChild(ul);
      }
    }

    if (!imp) {
      box.appendChild(node('p', 'small', 'Your imported games could not be read just now.'));
    } else if (imp.games.length) {
      box.appendChild(node('h4', null, 'Your imported games (' + imp.games.length + ' of ' + imp.limit + ')'));
      const table = node('table');
      const head = node('tr');
      ['Played', 'White', 'Black', 'You', 'Coach', ''].forEach((t) => head.appendChild(node('th', null, t)));
      table.appendChild(head);
      imp.games.forEach((g) => {
        const tr = node('tr');
        const status = g.status === 'WAITING' ? 'waiting' : g.status === 'ANALYSED' ? 'analysed' : 'skipped' + (g.reason ? ': ' + g.reason : '');
        const del = node('button', null, 'Delete');
        del.type = 'button';
        del.title = 'Removes the game and everything the coach made from it';
        del.addEventListener('click', async () => {
          del.disabled = true;
          try { await api.deleteImport(g.id); } catch (e) { /* already gone */ }
          await loadCoach();
        });
        const cell = node('td');
        cell.appendChild(del);
        tr.append(node('td', null, g.playedAt.slice(0, 10)), node('td', null, g.white), node('td', null, g.black),
          node('td', null, g.yourSide + ' · ' + g.result), node('td', null, status), cell);
        table.appendChild(tr);
      });
      box.appendChild(table);
    }
    return box;
  }

  // ---------------------------------------------------------------- the computer's opponents (Home)

  function buildBots() {
    BOTS.forEach((b) => {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'bot';
      btn.setAttribute('role', 'radio');
      btn.dataset.level = b.level;
      const face = document.createElement('span');
      face.className = 'face';
      face.textContent = b.face;
      const who = document.createElement('span');
      who.className = 'who';
      who.textContent = b.name;
      const how = document.createElement('span');
      how.className = 'how';
      how.textContent = 'Level ' + b.level + ' · ' + b.how;
      btn.append(face, who, how);
      btn.addEventListener('click', () => chooseSkill(b.level));
      el.bots.appendChild(btn);
    });
  }

  function chooseSkill(level) {
    el.skill.value = level;
    el.skillOut.textContent = level;
    savePref('chess.skill', String(level));
    renderControls();
  }

  /** Marks the opponent whose level the slider is on. Between two of them, none is marked. */
  function renderBots() {
    const level = Number(el.skill.value);
    el.bots.querySelectorAll('.bot').forEach((b) => {
      b.setAttribute('aria-checked', Number(b.dataset.level) === level ? 'true' : 'false');
      b.disabled = state.apiUp === false;
    });
  }

  /** What was picked last time is what is picked now. */
  function restoreChoices() {
    const skill = Number(pref('chess.skill', '10', Array.from({ length: 21 }, (_, i) => String(i))));
    el.skill.value = skill;
    el.skillOut.textContent = skill;
    el.side.value = pref('chess.side', 'WHITE', ['WHITE', 'BLACK']);
    el.tc.value = pref('chess.tc', '300+3', [...el.tc.options].map((o) => o.value));
    el.fcolor.value = pref('chess.fcolor', 'RANDOM', ['RANDOM', 'WHITE', 'BLACK']);
    el.side.addEventListener('change', () => savePref('chess.side', el.side.value));
    el.tc.addEventListener('change', () => savePref('chess.tc', el.tc.value));
    el.fcolor.addEventListener('change', () => savePref('chess.fcolor', el.fcolor.value));
  }

  // ---------------------------------------------------------------- Settings
  //
  // Four groups (board, pieces, onBoard, movement), each a few named settings. They are kept in this browser at once
  // (localStorage, so the page looks right before anything is asked of the server) and, when somebody is signed in, saved
  // to their account too (PUT /settings; the server packs each group into the bits of one database row). When a person
  // signs in, what the account holds wins; an account with nothing saved takes what this browser has.

  const SETTINGS_KEY = 'chess.settings';
  let options = null;           // the server's list of settings and what each may be; null until it has answered
  const controls = {};          // 'group.name' -> function(value) that brings that control up to date
  const unsent = {};            // changes not yet saved to the account: {group: {name: value}}
  let sendTimer = 0;
  let sync = { kind: 'local', message: '' };   // what the status line says: local, saving, saved, failed
  let syncedFor = null;         // the person whose saved settings have been fetched

  const onOff = (v) => (v ? 'on' : 'off');

  /** Takes whatever was saved (or sent), keeping only the settings that exist and have the right kind of value. */
  function mergeSettings(base, saved) {
    const out = clone(base);
    if (!saved || typeof saved !== 'object') return out;
    Object.keys(DEFAULTS).forEach((g) => Object.keys(DEFAULTS[g]).forEach((n) => {
      const v = saved[g] && saved[g][n];
      if (typeof v === typeof DEFAULTS[g][n]) out[g][n] = v;
    }));
    return out;
  }

  /** Puts a choice the server does not offer (saved by another version of the page) back to the default. */
  function sanitize() {
    if (!options) return;
    options.fields.forEach((f) => {
      if (f.kind === 'choice' && !f.choices.some((c) => c.code === settings[f.group][f.name])) settings[f.group][f.name] = f.default;
      if (f.group === 'pieces' && f.name === 'set') f.choices.forEach((c) => { if (c.sprite) SPRITES[c.code] = c.sprite; });
    });
  }

  function readSettings() {
    let saved = null;
    try { saved = JSON.parse(localStorage.getItem(SETTINGS_KEY)); } catch (e) { saved = null; }
    settings = mergeSettings(DEFAULTS, saved);
    if (!saved) {     // first visit since the settings became one object: keep what the older keys held
      const old = (k, allowed) => pref('chess.' + k, null, allowed);
      const onoffs = (g, n, k) => { const v = old(k, ['on', 'off']); if (v) settings[g][n] = v === 'on'; };
      const room = old('room', ['club', 'library', 'parchment', 'night']);
      const board = old('board', ['classic', 'green', 'slate', 'marble', 'walnut']);
      const set = old('pieceSet', ['modern', 'classic']);
      const speed = old('speed', ['slow', 'normal', 'fast', 'off']);
      if (room) settings.board.room = room;
      if (board) settings.board.theme = board;
      if (set) settings.pieces.set = set;
      if (speed) settings.movement.speed = speed;
      onoffs('onBoard', 'coordinates', 'coords'); onoffs('onBoard', 'legalMoves', 'dots');
      onoffs('onBoard', 'lastMove', 'lastmove'); onoffs('onBoard', 'scoreBar', 'scorebar');
    }
  }

  const cacheSettings = () => savePref(SETTINGS_KEY, JSON.stringify(settings));

  /** Puts the chosen look on the page. The colours themselves are in style.css, under these names. */
  function applyLook() {
    const d = document.documentElement.dataset;
    const s = settings;
    d.room = s.board.room;
    d.board = s.board.theme;
    d.psize = s.pieces.size;
    d.tilt = onOff(s.pieces.tilt);
    d.shadow = onOff(s.pieces.shadow);
    d.coords = onOff(s.onBoard.coordinates);
    d.dots = onOff(s.onBoard.legalMoves);
    d.lastmove = onOff(s.onBoard.lastMove);
    d.scorebar = onOff(s.onBoard.scoreBar);
    d.checkglow = onOff(s.onBoard.checkGlow);
    Object.keys(controls).forEach((k) => { const [g, n] = k.split('.'); controls[k](settings[g][n]); });
    renderSettingsStatus();
  }

  function markChoices(host, value) {
    host.querySelectorAll('.choice').forEach((c) => c.setAttribute('aria-checked', c.dataset.value === value ? 'true' : 'false'));
  }

  /** One row of choices: a small picture of each, and its name. */
  function buildChoices(host, items, paint, pick) {
    host.replaceChildren();
    items.forEach(([value, label]) => {
      const b = document.createElement('button');
      b.type = 'button';
      b.className = 'choice';
      b.dataset.value = value;
      b.setAttribute('role', 'radio');
      const sw = paint(value);
      const name = document.createElement('span');
      name.textContent = label;
      b.append(sw, name);
      b.addEventListener('click', () => pick(value));
      host.appendChild(b);
    });
  }

  function paintRoom(value) {
    const sw = document.createElement('span');
    sw.className = 'swatch';
    sw.dataset.room = value;
    sw.style.background = 'linear-gradient(to bottom, var(--head-bg) 0 26%, var(--brass) 26% 32%, transparent 32%), var(--page)';
    return sw;
  }

  function paintBoard(value) {
    const sw = document.createElement('span');
    sw.className = 'swatch sqs';
    sw.dataset.board = value;
    for (let i = 0; i < 8; i++) {
      const q = document.createElement('span');
      const light = (i + (i > 3 ? 1 : 0)) % 2 === 0;
      q.style.background = light ? 'var(--light-sq)' : 'var(--dark-sq)';
      q.style.backgroundImage = 'var(--grain)';
      sw.appendChild(q);
    }
    return sw;
  }

  function paintPieces(value) {
    const sw = document.createElement('span');
    sw.className = 'swatch pieces';
    sw.append(pieceEl('WHITE', 'n', value), pieceEl('BLACK', 'q', value));
    return sw;
  }

  /** Four rows of the board with every kind of piece on it, drawn with the settings in force. */
  function renderPreview() {
    const back = 'rnbqkbnr';
    const rows = [['BLACK', back], ['BLACK', 'pppppppp'], ['WHITE', 'pppppppp'], ['WHITE', back]];
    const frag = document.createDocumentFragment();
    rows.forEach(([color, kinds], r) => {
      [...kinds].forEach((kind, c) => {
        const q = document.createElement('div');
        q.className = 'sq ' + ((r + c) % 2 === 0 ? 'light' : 'dark');
        q.appendChild(pieceEl(color, kind));
        frag.appendChild(q);
      });
    });
    el.preview.replaceChildren(frag);
  }

  // The tiles and the plain controls, built from the server's list.
  const TILES = {
    'board.room': [() => el.setRoom, paintRoom],
    'board.theme': [() => el.setBoard, paintBoard],
    'pieces.set': [() => el.setPieces, paintPieces]
  };
  const PLAIN_HOSTS = { pieces: () => el.setPiecesMore, onBoard: () => el.setOnBoard, movement: () => el.setMovement };

  function buildSettings() {
    Object.keys(controls).forEach((k) => delete controls[k]);
    Object.values(PLAIN_HOSTS).forEach((h) => h().replaceChildren());
    options.fields.forEach((f) => {
      const key = f.group + '.' + f.name;
      if (TILES[key]) {
        const [host, paint] = TILES[key];
        buildChoices(host(), f.choices.map((c) => [c.code, c.label]), paint, (v) => setSetting(f.group, f.name, v));
        controls[key] = (v) => markChoices(host(), v);
        return;
      }
      const host = PLAIN_HOSTS[f.group];
      if (!host) return;
      if (f.kind === 'flag') {
        const label = document.createElement('label');
        label.className = 'switch';
        const box = document.createElement('input');
        box.type = 'checkbox';
        const text = document.createElement('span');
        text.textContent = f.label;
        label.append(box, text);
        box.addEventListener('change', () => setSetting(f.group, f.name, box.checked));
        host().appendChild(label);
        controls[key] = (v) => { box.checked = !!v; };
      } else {
        const row = document.createElement('div');
        row.className = 'row';
        const label = document.createElement('label');
        label.textContent = f.label;
        const select = document.createElement('select');
        select.id = 'set-' + f.group + '-' + f.name;
        label.htmlFor = select.id;
        f.choices.forEach((c) => {
          const o = document.createElement('option');
          o.value = c.code;
          o.textContent = c.label;
          select.appendChild(o);
        });
        select.addEventListener('change', () => setSetting(f.group, f.name, select.value));
        row.append(label, select);
        host().appendChild(row);
        controls[key] = (v) => { select.value = v; };
      }
    });
  }

  function renderSettingsStatus() {
    const note = sync.kind === 'saved' ? 'Saved to your account, so they follow you to other browsers.'
      : sync.kind === 'saving' ? 'Saving to your account…'
        : sync.kind === 'failed' ? 'Could not save to your account (' + sync.message + '). They are kept in this browser.'
          : sync.kind === 'refused' ? sync.message
            : canSave() ? 'Settings take effect at once and are saved to your account.'
              : state.account && state.account.authentication !== 'OFF'
                ? 'Settings take effect at once. They are kept in this browser; sign in to keep them with your account.'
                : 'Settings take effect at once and are kept in this browser.';
    el.settingsStatus.textContent = note;
    el.settingsStatus.classList.toggle('bad', sync.kind === 'failed' || sync.kind === 'refused');
  }

  const canSave = () => !!state.account && state.account.authentication !== 'OFF' && !!state.account.signedIn;

  function setSetting(group, name, value) {
    if (settings[group][name] === value) return;
    // At least one way of moving a piece has to stay on, or the board could not be played. The server insists as well.
    if (group === 'movement' && value === false && (name === 'clickToMove' || name === 'dragToMove')
        && !settings.movement[name === 'clickToMove' ? 'dragToMove' : 'clickToMove']) {
      sync = { kind: 'refused', message: 'Keep at least one way of moving a piece switched on.' };
      applyLook();
      return;
    }
    settings[group][name] = value;
    (unsent[group] = unsent[group] || {})[name] = value;
    changed(group === 'pieces' || group === 'board');
    scheduleSave();
  }

  /** Everything that shows a setting is brought up to date. */
  function changed(redraw) {
    cacheSettings();
    if (sync.kind === 'refused') sync = { kind: 'local', message: '' };
    state.flights = [];
    applyLook();
    if (redraw) { renderPreview(); render(); }
    else renderBoard();
  }

  function scheduleSave() {
    clearTimeout(sendTimer);
    if (!canSave()) return;
    sync = { kind: 'saving', message: '' };
    renderSettingsStatus();
    sendTimer = setTimeout(flushSettings, 450);
  }

  async function flushSettings() {
    clearTimeout(sendTimer);
    if (!canSave()) return;
    const patch = clone(unsent);
    if (!Object.keys(patch).length) return;
    Object.keys(unsent).forEach((g) => delete unsent[g]);
    try {
      await api.putSettings(patch);
      sync = Object.keys(unsent).length ? { kind: 'saving', message: '' } : { kind: 'saved', message: '' };
    } catch (e) {
      Object.keys(patch).forEach((g) => { unsent[g] = Object.assign({}, patch[g], unsent[g]); });
      sync = { kind: 'failed', message: e instanceof ApiError ? e.message : 'the server did not answer' };
    }
    renderSettingsStatus();
  }

  /** After sign-in: the account's saved settings, if it has any, replace what this browser holds. */
  async function syncSettings() {
    if (!canSave()) { syncedFor = null; renderSettingsStatus(); return; }
    if (syncedFor === state.account.subject) return;
    syncedFor = state.account.subject;
    try {
      const r = await api.settings();
      if (r.saved) {
        settings = mergeSettings(DEFAULTS, r.settings);
        sanitize();
        Object.keys(unsent).forEach((g) => delete unsent[g]);
        sync = { kind: 'saved', message: '' };
        changed(true);
      } else if (JSON.stringify(settings) !== JSON.stringify(DEFAULTS)) {
        Object.assign(unsent, clone(settings));        // nothing saved yet: keep what this browser had
        await flushSettings();
      } else {
        sync = { kind: 'saved', message: '' };
        renderSettingsStatus();
      }
    } catch (e) {
      syncedFor = null;
      sync = { kind: 'failed', message: e instanceof ApiError ? e.message : 'the server did not answer' };
      renderSettingsStatus();
    }
  }

  async function loadOptions() {
    if (options) return;
    try {
      options = await api.settingsOptions();
    } catch (e) { return; }              // asked again when the server next answers
    sanitize();
    buildSettings();
    applyLook();
    renderPreview();
  }

  function resetSettings() {
    settings = clone(DEFAULTS);
    options && options.fields.forEach((f) => { settings[f.group][f.name] = f.default; });
    Object.keys(unsent).forEach((g) => delete unsent[g]);
    Object.assign(unsent, clone(settings));
    changed(true);
    if (canSave()) { sync = { kind: 'saving', message: '' }; renderSettingsStatus(); flushSettings(); }
  }

  function wireSettings() {
    readSettings();
    el.btnResetLook.addEventListener('click', resetSettings);
    if (PREFERS_REDUCED) {
      $('motion-note').textContent = 'Your system asks for less motion, so pieces jump straight to their squares whatever is chosen here.';
    }
    applyLook();
    renderPreview();
  }

  /** What the server said about itself, for the About box. */
  function renderAbout() {
    const e = state.engine;
    el.aboutEngine.textContent = !e ? 'not answering' : e.status === 'DOWN' ? 'not running' : (e.name || 'running') + (e.status === 'BUSY' ? ' (busy)' : '');
    const d = state.database;
    el.aboutStore.textContent = !d ? 'unknown'
      : d.kind === 'MEMORY' ? 'server memory: games are lost when it stops'
        : (d.kind === 'MYSQL' ? 'MySQL' : d.kind) + (d.status === 'UP' ? '' : ' (not answering)');
  }

  function wirePuzzleButtons() {
    el.btnPuzzle.addEventListener('click', nextPuzzle);
    el.btnPuzzleGiveUp.addEventListener('click', giveUpPuzzle);
    el.btnPuzzleClose.addEventListener('click', closePuzzle);
  }

  // ---------------------------------------------------------------- health, offline banner, start-up

  function setApiUp(up) {
    const changed = state.apiUp !== up;
    state.apiUp = up;
    el.pillApi.textContent = 'API: ' + (up ? 'up' : 'down');
    el.pillApi.className = 'pill ' + (up ? 'up' : 'down');
    updateBanner();
    if (changed && up && state.game) renderControls();
    if (changed && !up) renderControls();
  }

  function updateBanner() {
    if (state.apiUp === false) {
      el.banner.className = 'banner';
      el.banner.textContent = 'The chess API is not reachable. The board is read-only until it comes back. No move is made locally.';
    } else if (state.engine && state.engine.status === 'DOWN') {
      el.banner.className = 'banner info';
      el.banner.textContent = 'Stockfish is not running. Analysis and engine moves will fail. ' + state.engine.message;
    } else {
      el.banner.className = 'banner hidden';
      el.banner.textContent = '';
    }
  }

  async function pollHealth() {
    const wasDown = state.apiUp === false;
    try {
      const h = await api.health();
      state.engine = h.engine;
      state.database = h.database;
      const s = h.engine.status;
      el.pillEngine.textContent = 'Engine: ' + (s === 'UP' ? (h.engine.name || 'up') : s === 'BUSY' ? 'busy' : 'down');
      el.pillEngine.className = 'pill ' + (s === 'UP' ? 'up' : s === 'BUSY' ? 'warn' : 'down');
      el.pillEngine.title = h.engine.message;
      if (wasDown && state.game && !state.busy && !inMatch() && !inPuzzle() && !inLesson()) {
        try { setGame(await api.get(state.game.id)); } catch (e) { /* resync failed, keep what we have */ }
      }
      // A match resyncs itself: its WebSocket reconnects and the server sends the whole state again.
    } catch (e) {
      state.engine = null;
      state.database = null;
      el.pillEngine.textContent = 'Engine: unknown';
      el.pillEngine.className = 'pill down';
    }
    updateBanner();
    renderAbout();
    if (!options && state.apiUp) loadOptions();
  }

  function buildEpOptions() {
    const none = document.createElement('option');
    none.value = ''; none.textContent = 'none';
    el.edEp.appendChild(none);
    ['3', '6'].forEach((rank) => [...FILES].forEach((f) => {
      const o = document.createElement('option');
      o.value = f + rank; o.textContent = f + rank;
      el.edEp.appendChild(o);
    }));
  }

  async function start() {
    wireMatchButtons();
    wirePuzzleButtons();
    restoreChoices();
    buildBots();
    el.btnOpponents.addEventListener('click', () => { el.boxPlay.classList.toggle('open'); renderControls(); });
    wireSettings();
    wireTabs();
    state.section = PAGE_TABS.includes(state.tab) ? 'home' : state.tab;
    setInterval(renderClocks, 100);
    buildTray();
    buildEpOptions();
    el.skillOut.textContent = el.skill.value;
    render();
    await pollHealth();
    setInterval(pollHealth, 5000);
    if (state.apiUp) {
      await loadAccount();
      await restoreIamSignIn();
    }
    render();
    if (state.tab === 'coach') loadCoach();
    if (state.tab === 'lessons') loadLessons();
    await loadOptions();
    await syncSettings();
    // Puzzles belong to a signed-in person, so with sign-in off there is nothing to ask for.
    if (state.apiUp && state.account && state.account.signedIn) loadPuzzleStatus();
    if (state.apiUp && !needsSignIn()) await resumeMatch();
    let id = null;
    try { id = localStorage.getItem('chess.gameId'); } catch (e) { /* ignore */ }
    if (id && state.apiUp && !needsSignIn()) {
      try {
        setGame(await api.get(id));
      } catch (e) {
        if (e instanceof ApiError && e.status === 404) {
          try { localStorage.removeItem('chess.gameId'); } catch (x) { /* ignore */ }
          state.notice = { message: 'Your last game is gone. It belongs to another account, or the server was restarted: games are kept in memory only.', reasons: [] };
          render();
        }
      }
    }
  }

  start();
})();
