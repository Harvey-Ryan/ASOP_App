// ASOP tab for the RSI Launcher (asop-player, Phase 2d). Read-only.
//
// Added to the launcher's page by the ASOP player app (launcher.rs). It draws
// a small "ASOP" button and a panel next to the launcher's own page, from the
// snapshot the app writes (window.asopTab.read(), given by the preload block).
// No network, no token, no timer: it reads the snapshot when the panel opens
// and when the launcher window comes back into focus. Text goes in as text
// nodes only, never as markup. "Open in app" asks the app to show a view.
(function () {
  "use strict";
  var api = window.asopTab;
  if (!api || document.getElementById("asop-tab")) return;

  var CSS =
    "#asop-tab{position:fixed;left:16px;bottom:16px;z-index:2147483000;font:14px/1.4 system-ui,'Segoe UI',sans-serif;color:#e8e6e1}" +
    "#asop-tab button{font:inherit;cursor:pointer}" +
    "#asop-tab .asop-pill{background:#212121;color:#d4a72c;border:1px solid #d4a72c;border-radius:16px;padding:6px 14px;font-weight:600;letter-spacing:.08em}" +
    "#asop-tab .asop-panel{position:absolute;left:0;bottom:44px;width:360px;max-height:70vh;overflow:auto;background:#181818;border:1px solid #3a3a3a;border-radius:10px;padding:14px 16px}" +
    "#asop-tab h2{margin:0 0 8px;font-size:16px;color:#d4a72c}" +
    "#asop-tab h3{margin:12px 0 4px;font-size:13px;color:#ada9a0;text-transform:uppercase;letter-spacing:.06em}" +
    "#asop-tab p{margin:2px 0}" +
    "#asop-tab .asop-meta{color:#ada9a0;font-size:13px}" +
    "#asop-tab .asop-sos{border-left:3px solid #e06c5a;padding-left:8px;margin:6px 0}" +
    "#asop-tab .asop-row{display:flex;justify-content:space-between;gap:8px;margin:4px 0}" +
    "#asop-tab .asop-btn{background:#2a2a2a;color:#e8e6e1;border:1px solid #4a4a4a;border-radius:6px;padding:4px 10px;margin-top:10px}";

  function h(tag, cls, text) {
    var e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text !== undefined && text !== null) e.textContent = String(text);
    return e;
  }

  function when(iso) {
    var d = new Date(iso);
    if (isNaN(d.getTime())) return "";
    return d.toLocaleString(undefined, { weekday: "short", day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
  }

  function load() {
    var text = null;
    try {
      text = api.read();
    } catch (e) {
      text = null;
    }
    if (!text) return null;
    try {
      var s = JSON.parse(text);
      return s && s.v === 1 ? s : null;
    } catch (e) {
      return null;
    }
  }

  function openButton(label, view) {
    var b = h("button", "asop-btn", label);
    b.type = "button";
    b.addEventListener("click", function () {
      api.open(view);
    });
    return b;
  }

  function eventLine(e) {
    var row = h("div", "asop-row");
    row.append(h("span", "", e.name + (e.shared ? " (shared)" : "")), h("span", "asop-meta", when(e.start)));
    var wrap = h("div");
    wrap.append(row, h("p", "asop-meta", e.server + (e.signedUp ? " · signed up" : "")));
    return wrap;
  }

  function render(panel) {
    var s = load();
    panel.replaceChildren(h("h2", "", "ASOP"));
    if (!s) {
      panel.append(h("p", "asop-meta", "Open the ASOP Player app and sign in to see your ops here."), openButton("Open ASOP Player", "home"));
      return;
    }
    if (s.crew) {
      panel.append(h("h3", "", "Crew card"), h("p", "", s.crew.name));
      panel.append(h("p", "asop-meta", (s.crew.servers || []).join(" · ") + (s.crew.party ? " · in a party of " + s.crew.party : "")));
    }
    panel.append(h("h3", "", "Next op"));
    if (s.nextOp) panel.append(eventLine(s.nextOp));
    else panel.append(h("p", "asop-meta", "You are not signed up for an op."));
    var sos = s.sos || [];
    if (sos.length) {
      panel.append(h("h3", "", "SOS calls"));
      sos.forEach(function (c) {
        var b = h("div", "asop-sos");
        b.append(h("p", "", c.who + " needs " + String(c.kind).toLowerCase()), h("p", "asop-meta", c.place + " · " + when(c.openedAt)));
        panel.append(b);
      });
      panel.append(openButton("Answer in the app", "sos"));
    }
    panel.append(h("h3", "", "Coming up"));
    var up = s.upcoming || [];
    if (up.length) up.forEach(function (e) { panel.append(eventLine(e)); });
    else panel.append(h("p", "asop-meta", "Nothing in the next week."));
    panel.append(openButton("Sign up in the app", "events"));
    panel.append(h("p", "asop-meta", "Updated " + when(s.writtenAt) + ". Read-only: changes happen in the app."));
  }

  function start() {
    var style = h("style");
    style.textContent = CSS;
    document.head.append(style);
    var root = h("div");
    root.id = "asop-tab";
    var pill = h("button", "asop-pill", "ASOP");
    pill.type = "button";
    pill.setAttribute("aria-expanded", "false");
    var panel = h("div", "asop-panel");
    panel.hidden = true;
    pill.addEventListener("click", function () {
      panel.hidden = !panel.hidden;
      pill.setAttribute("aria-expanded", String(!panel.hidden));
      if (!panel.hidden) render(panel);
    });
    window.addEventListener("focus", function () {
      if (!panel.hidden) render(panel);
    });
    document.addEventListener("keydown", function (e) {
      if (e.key === "Escape" && !panel.hidden) {
        panel.hidden = true;
        pill.setAttribute("aria-expanded", "false");
      }
    });
    root.append(panel, pill);
    document.body.append(root);
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start);
  else start();
})();
