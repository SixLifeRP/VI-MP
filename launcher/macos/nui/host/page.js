// Put first into every resource page (helper.mm, before the page's own scripts). The Mac counterpart of the SHIM in
// VI:MP's cli/src/nui.rs: FiveM's GetParentResourceName() and invokeNative('openUrl'), callbacks through
// fetch / XMLHttpRequest, errors to the client log. The pages here are nui://<resource>/<file>, so that
// scheme needs no rewriting and https://cfx-nui-<resource>/ addresses are turned into it.
(function () {
  var R = __RES__, RL = R.toLowerCase(), pend = {}, seq = 1;
  var hand = window.__vimpPost;  // helper.mm's way to the host; the page never sees it
  delete window.__vimpPost;
  function tell(o) { try { hand(JSON.stringify(o)); } catch (e) {} }
  window.GetParentResourceName = function () { return R; };
  window.invokeNative = function (t, a) { if (t === 'openUrl' && typeof a === 'string') tell({ t: 'open', url: a }); };
  function ready() { setTimeout(function () { tell({ t: 'ready' }); }, 0); }
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', ready, { once: true }); else ready();
  function post(res, name, body) {
    return new Promise(function (ok) {
      var id = seq++; pend[id] = ok;
      tell({ t: 'call', id: id, res: res, name: name, body: body == null ? '{}' : String(body) });
    });
  }

  // ---- errors to the client log, at most 10 every 2 s --------------------------------------------------
  var logN = 0, logT = Date.now();
  function sendLog(m, stack) {
    try {
      var now = Date.now(); if (now - logT > 2000) { logT = now; logN = 0; } if (++logN > 10) return;
      var o = { t: 'log', msg: String(m).slice(0, 512) }; if (stack !== undefined) o.stack = String(stack).slice(0, 2048);
      tell(o);
    } catch (e) {}
  }
  window.addEventListener('error', function (e) {
    sendLog((e.message || 'error') + (e.filename ? ' @ ' + e.filename + ':' + e.lineno : ''), e.error && e.error.stack || '');
  });
  window.addEventListener('unhandledrejection', function (e) {
    var r = e.reason; sendLog('unhandled rejection: ' + (r && r.stack || r && r.message || r), r && r.stack || '');
  });
  var CE = console.error;
  if (CE) console.error = function () {
    try {
      var a = [];
      for (var i = 0; i < arguments.length; i++) a.push(typeof arguments[i] === 'string' ? arguments[i] : (arguments[i] && arguments[i].message) || String(arguments[i]));
      sendLog(a.join(' '));
    } catch (e) {}
    return CE.apply(console, arguments);
  };

  // ---- addresses ---------------------------------------------------------------------------------------
  function rw(u) {
    if (typeof u !== 'string') return u;
    var m = u.match(/^https?:\/\/cfx-nui-([A-Za-z0-9_-]+)\/(.*)$/i);
    return m ? 'nui://' + m[1].toLowerCase() + '/' + m[2] : u;
  }
  function rwCss(v) {
    return typeof v === 'string' && /cfx-nui-/i.test(v)
      ? v.replace(/https?:\/\/cfx-nui-([A-Za-z0-9_-]+)\//gi, function (_, h) { return 'nui://' + h.toLowerCase() + '/'; }) : v;
  }
  // A callback: https://<resource>/<name> with any method, or the page's own origin
  // (https://cfx-nui-<resource>/ on Windows, nui://<resource>/ here) with a method that sends something.
  function cb(u, m) {
    try {
      var x = new URL(String(u), location.href), h = x.hostname.toLowerCase(), p = x.protocol;
      var meth = String(m || 'GET').toUpperCase(), reads = meth === 'GET' || meth === 'HEAD' || meth === 'OPTIONS';
      if (p === 'nui:') { if (reads) return null; }
      else if (p !== 'https:' && p !== 'http:') return null;
      else if (h.indexOf('cfx-nui-') === 0) { if (reads) return null; h = h.slice(8); }
      else if (h.indexOf('.') >= 0 || h === 'localhost') return null;
      var name = decodeURIComponent(x.pathname.replace(/^\//, '')); if (!name) return null;
      return [h === RL ? R : h, name];
    } catch (e) {}
    return null;
  }
  function readBody(b) {
    if (b == null) return Promise.resolve('{}');
    if (typeof b === 'string') return Promise.resolve(b);
    if (typeof URLSearchParams !== 'undefined' && b instanceof URLSearchParams) return Promise.resolve(b.toString());
    if (typeof FormData !== 'undefined' && b instanceof FormData) { var o = {}; b.forEach(function (v, k) { o[k] = v; }); return Promise.resolve(JSON.stringify(o)); }
    if (typeof Blob !== 'undefined' && b instanceof Blob) return b.text();
    if (typeof ArrayBuffer !== 'undefined' && (b instanceof ArrayBuffer || ArrayBuffer.isView(b))) { try { return Promise.resolve(new TextDecoder().decode(b)); } catch (e) {} }
    return Promise.resolve(String(b));
  }
  function resp(t) {
    if (t == null || t === '') t = '{}';
    return new Response(t, { status: 200, headers: { 'Content-Type': 'application/json; charset=UTF-8' } });
  }
  var F = window.fetch;
  window.fetch = function (u, o) {
    var isReq = u && typeof u === 'object' && typeof u.url === 'string';
    var url = rw(isReq ? u.url : typeof u === 'string' ? u : String(u));
    var meth = (o && o.method) || (isReq && u.method) || 'GET';
    var c = cb(url, meth);
    if (!c) {
      if (isReq) { if (url !== u.url) return F.call(this, new Request(url, u), o); return F.apply(this, arguments); }
      return F.call(this, url, o);
    }
    var sig = (o && o.signal) || (isReq && u.signal);
    if (sig && sig.aborted) return Promise.reject(new DOMException('The operation was aborted.', 'AbortError'));
    var bp = (o && o.body != null) ? readBody(o.body)
      : (isReq && meth.toUpperCase() !== 'GET' && meth.toUpperCase() !== 'HEAD' ? u.clone().text().then(function (t) { return t || '{}'; }) : Promise.resolve('{}'));
    return bp.then(function (b) { return post(c[0], c[1], b); }).then(resp);
  };
  var X = window.XMLHttpRequest.prototype, O = X.open, S = X.send, HD = X.setRequestHeader;
  X.open = function (m, u) {
    this.__vm = m || 'GET'; var ru = rw(typeof u === 'string' ? u : String(u)); this.__vu = ru; this.__v = cb(ru, this.__vm);
    if (!this.__v) { var a = Array.prototype.slice.call(arguments); a[1] = ru; return O.apply(this, a); }
  };
  X.setRequestHeader = function () { if (!this.__v) return HD.apply(this, arguments); };
  X.send = function (b) {
    var t = this; if (!t.__v) return S.apply(t, arguments);
    readBody(b).then(function (body) { return post(t.__v[0], t.__v[1], body); }).then(function (r) {
      var rt = t.responseType || '', rv = r;
      if (rt === 'json') { try { rv = JSON.parse(r); } catch (e) { rv = null; } }
      else if (rt === 'arraybuffer') { try { rv = new TextEncoder().encode(r).buffer; } catch (e) {} }
      else if (rt === 'blob') { rv = new Blob([r], { type: 'application/json; charset=UTF-8' }); }
      Object.defineProperty(t, 'readyState', { value: 4, configurable: true });
      Object.defineProperty(t, 'status', { value: 200, configurable: true });
      Object.defineProperty(t, 'statusText', { value: 'OK', configurable: true });
      Object.defineProperty(t, 'response', { value: rv, configurable: true });
      Object.defineProperty(t, 'responseURL', { value: t.__vu || '', configurable: true });
      if (rt === '' || rt === 'text') Object.defineProperty(t, 'responseText', { value: r, configurable: true });
      t.getResponseHeader = function (k) { return String(k).toLowerCase() === 'content-type' ? 'application/json; charset=UTF-8' : null; };
      t.getAllResponseHeaders = function () { return 'content-type: application/json; charset=UTF-8\r\n'; };
      ['readystatechange', 'load', 'loadend'].forEach(function (ev) { t.dispatchEvent(new Event(ev)); });
    });
  };
  function wrapProp(C, k, fn) {
    try {
      var d = Object.getOwnPropertyDescriptor(C.prototype, k); if (!d || !d.set) return;
      Object.defineProperty(C.prototype, k, { configurable: true, enumerable: d.enumerable, get: d.get, set: function (v) { d.set.call(this, fn(v)); } });
    } catch (e) {}
  }
  [window.HTMLImageElement, window.HTMLMediaElement, window.HTMLScriptElement, window.HTMLSourceElement, window.HTMLIFrameElement]
    .forEach(function (c) { if (c) wrapProp(c, 'src', rw); });
  if (window.HTMLLinkElement) wrapProp(window.HTMLLinkElement, 'href', rw);
  if (window.Audio) { var OA = window.Audio; window.Audio = function (u) { return u === undefined ? new OA() : new OA(rw(u)); }; window.Audio.prototype = OA.prototype; }
  var SA = Element.prototype.setAttribute;
  Element.prototype.setAttribute = function (k, v) {
    var kl = String(k).toLowerCase();
    if (kl === 'src' || kl === 'href' || kl === 'poster') v = rw(v); else if (kl === 'style') v = rwCss(v);
    return SA.call(this, k, v);
  };
  if (window.CSSStyleDeclaration) {
    if (CSSStyleDeclaration.prototype.setProperty) {
      var SP = CSSStyleDeclaration.prototype.setProperty;
      CSSStyleDeclaration.prototype.setProperty = function (p, v, pr) { return SP.call(this, p, rwCss(v), pr); };
    }
    wrapProp(CSSStyleDeclaration, 'backgroundImage', rwCss);
    wrapProp(CSSStyleDeclaration, 'background', rwCss);
  }

  // ---- what the native side calls ----------------------------------------------------------------------
  var N = {};
  Object.defineProperty(window, '__vimpNui', { value: N });
  N.reply = function (id, text) { var fn = pend[id]; delete pend[id]; if (fn) fn(text); };
  N.message = function (data) { window.dispatchEvent(new MessageEvent('message', { data: data })); };
})();
