// SkillPilot: minimal progressive-enhancement helpers (CSP-safe, no inline handlers).
(function () {
  "use strict";

  function showToast(msg, level) {
    var box = document.getElementById("toasts");
    if (!box || !msg) return;
    var el = document.createElement("div");
    el.className = "toast" + (level === "error" ? " error" : "");
    el.setAttribute("role", level === "error" ? "alert" : "status");
    el.textContent = msg;
    box.appendChild(el);
    setTimeout(function () { el.classList.add("hide"); }, 3800);
    setTimeout(function () { el.remove(); }, 4300);
  }

  document.addEventListener("toast", function (e) {
    var d = e.detail || {};
    showToast(d.msg, d.level);
  });

  function scrollChat() {
    var log = document.getElementById("chat-log");
    if (log) log.scrollTop = log.scrollHeight;
  }

  // Mentor requests: show the user's message at once, then an animated "thinking" bubble
  // whose label walks through what the agent is doing until the reply arrives.
  var stepTimer = null;
  function startThinking(text) {
    var log = document.getElementById("chat-log");
    var empty = document.querySelector(".chat-empty");
    if (empty) empty.remove();
    if (log && text) {
      var el = document.createElement("div");
      el.className = "msg user pending";
      el.setAttribute("data-pending", "true");
      var meta = document.createElement("div");
      meta.className = "msg-meta";
      meta.textContent = "You";
      var body = document.createElement("div");
      body.className = "msg-body";
      body.textContent = text;
      el.appendChild(meta);
      el.appendChild(body);
      log.appendChild(el);
    }
    var step = document.querySelector("#thinking .thinking-step");
    if (step) {
      var steps = (step.getAttribute("data-steps") || "").split("|");
      var i = 0;
      step.textContent = steps[0] || "Thinking…";
      clearInterval(stepTimer);
      stepTimer = setInterval(function () {
        i = Math.min(i + 1, steps.length - 1);
        step.classList.add("swap");
        setTimeout(function () { step.textContent = steps[i]; step.classList.remove("swap"); }, 220);
      }, 2600);
    }
    setTimeout(scrollChat, 20);
  }
  function stopThinking() {
    clearInterval(stepTimer);
    document.querySelectorAll("#chat-log [data-pending]").forEach(function (el) { el.remove(); });
  }
  document.addEventListener("htmx:beforeRequest", function (e) {
    var form = e.detail.elt;
    if (!form || !form.getAttribute || form.getAttribute("data-chat") !== "true") return;
    var field = form.querySelector("[name=message]");
    startThinking(field ? field.value.trim() : "");
  });
  document.addEventListener("htmx:afterRequest", function (e) {
    var form = e.detail.elt;
    if (form && form.getAttribute && form.getAttribute("data-chat") === "true") stopThinking();
  });
  document.addEventListener("htmx:afterSwap", function (e) {
    if (e.detail.target && e.detail.target.id === "chat-log") {
      e.detail.target.querySelectorAll(".msg:not(.arrive)").forEach(function (m) { m.classList.add("arrive"); });
    }
  });
  // Streaming: when fetch streams are available, chat forms post to /mentor/stream and the
  // thinking bubble shows the agent's real progress (model calls, retries, model switches,
  // tools, fallback) as Server-Sent Events. Without them the form falls back to HTMX/HTML.
  var canStream = !!(window.fetch && window.ReadableStream && window.TextDecoder);
  function progress(msg) {
    clearInterval(stepTimer);
    var step = document.querySelector("#thinking .thinking-step");
    if (step) step.textContent = msg;
    var list = document.querySelector("#thinking .thinking-log");
    if (!list) return;
    var prev = list.querySelector("li.current");
    if (prev) prev.classList.remove("current");
    var li = document.createElement("li");
    li.className = "current";
    li.textContent = msg;
    list.appendChild(li);
    while (list.children.length > 6) list.removeChild(list.firstChild);
  }
  function setBusy(on) {
    var t = document.getElementById("thinking");
    if (t) t.classList.toggle("htmx-request", on);
    if (!on) { var l = document.querySelector("#thinking .thinking-log"); if (l) l.textContent = ""; }
    document.querySelectorAll("#chat-form button, #chat-form textarea, .suggestions .chip").forEach(function (el) { el.disabled = on; });
  }
  function handleEvent(name, data) {
    if (name === "progress") { progress(data); return; }
    stopThinking();
    setBusy(false);
    if (name === "error") { showToast(data, "error"); return; }
    var log = document.getElementById("chat-log");
    if (!log) return;
    var tmp = document.createElement("div");
    tmp.innerHTML = data; // server-rendered, escaped Templ output
    var added = [];
    while (tmp.firstElementChild) { added.push(tmp.firstElementChild); log.appendChild(tmp.firstElementChild); }
    added.forEach(function (el) {
      el.classList.add("arrive");
      if (window.htmx) window.htmx.process(el); // enables Approve / Reject buttons
    });
    document.dispatchEvent(new CustomEvent("chatSent"));
  }
  function stream(form, text) {
    var body = new URLSearchParams(new FormData(form)); // before setBusy: disabled fields are not submitted
    startThinking(text);
    setBusy(true);
    fetch("/mentor/stream", { method: "POST", body: body, credentials: "same-origin", headers: { "Accept": "text/event-stream" } })
      .then(function (res) {
        if (res.redirected) { location.href = res.url; return; }
        var type = res.headers.get("Content-Type") || "";
        if (!res.ok || type.indexOf("text/event-stream") !== 0) {
          throw new Error(res.status === 429 ? "Too many requests. Please wait a moment and try again." : "Request failed (" + res.status + ")");
        }
        var reader = res.body.getReader(), dec = new TextDecoder(), buf = "", finished = false;
        function pump() {
          return reader.read().then(function (r) {
            if (r.done) { if (!finished) handleEvent("error", "The connection closed before the reply arrived."); return; }
            buf += dec.decode(r.value, { stream: true });
            var i;
            while ((i = buf.indexOf("\n\n")) >= 0) {
              var chunk = buf.slice(0, i); buf = buf.slice(i + 2);
              var ev = "message", data = "";
              chunk.split("\n").forEach(function (line) {
                if (line.indexOf("event: ") === 0) ev = line.slice(7);
                else if (line.indexOf("data: ") === 0) data += line.slice(6);
              });
              var val; try { val = JSON.parse(data); } catch (_) { val = data; }
              if (ev === "done" || ev === "error") finished = true;
              handleEvent(ev, val);
            }
            return pump();
          });
        }
        return pump();
      })
      .catch(function (err) { stopThinking(); setBusy(false); showToast(err.message || "Network error. Check your connection and try again.", "error"); });
  }
  // Capture phase: runs before htmx's own submit listener, which stopPropagation then skips.
  document.addEventListener("submit", function (e) {
    var form = e.target;
    if (!canStream || !form.getAttribute || form.getAttribute("data-chat") !== "true") return;
    var field = form.querySelector("[name=message]");
    var text = field ? field.value.trim() : "";
    if (!text) return;
    e.preventDefault();
    e.stopPropagation();
    stream(form, text);
  }, true);

  // Enter sends, Shift+Enter adds a new line.
  document.addEventListener("keydown", function (e) {
    if (e.key !== "Enter" || e.shiftKey || e.isComposing) return;
    var t = e.target;
    if (!t || t.name !== "message" || !t.form || t.form.id !== "chat-form") return;
    e.preventDefault();
    if (t.value.trim() && typeof t.form.requestSubmit === "function") t.form.requestSubmit();
  });

  document.addEventListener("chatSent", function () {
    var form = document.getElementById("chat-form");
    if (form) form.reset();
    var empty = document.querySelector(".chat-empty");
    if (empty) empty.remove();
    setTimeout(scrollChat, 30);
  });

  document.addEventListener("htmx:responseError", function (e) {
    var xhr = e.detail.xhr;
    if (xhr && !xhr.getResponseHeader("HX-Trigger")) showToast("Request failed (" + xhr.status + ")", "error");
  });
  document.addEventListener("htmx:sendError", function () { showToast("Network error. Check your connection and try again.", "error"); });

  // Theme: apply the choice immediately (the form still posts and the server persists it).
  document.addEventListener("click", function (e) {
    var btn = e.target.closest && e.target.closest(".theme-opt");
    if (!btn) return;
    document.documentElement.setAttribute("data-theme", btn.value);
    document.querySelectorAll(".theme-opt").forEach(function (b) {
      var on = b.value === btn.value;
      b.classList.toggle("on", on);
      b.setAttribute("aria-pressed", on ? "true" : "false");
    });
  });

  // Loading state for full-page form posts (sign-in redirects, demo creation).
  document.addEventListener("submit", function (e) {
    var form = e.target;
    var label = form.getAttribute && form.getAttribute("data-loading");
    if (!label) return;
    var btn = form.querySelector("button[type=submit]");
    if (!btn) return;
    if (btn.getAttribute("aria-busy") === "true") { e.preventDefault(); return; }
    btn.setAttribute("aria-busy", "true");
    btn.textContent = label;
  });
  // Restore buttons when the page is shown again from the back/forward cache.
  window.addEventListener("pageshow", function (e) {
    if (!e.persisted) return;
    document.querySelectorAll("button[aria-busy=true]").forEach(function (b) { location.reload(); b.removeAttribute("aria-busy"); });
  });

  // Swaps replace only #main, so keep the sidebar's active link in sync with the URL
  // and close the mobile menu after navigating.
  function syncNav() {
    var path = location.pathname;
    document.querySelectorAll(".nav-link").forEach(function (a) {
      var on = a.getAttribute("href") === path;
      a.classList.toggle("active", on);
      a.setAttribute("aria-current", on ? "page" : "false");
    });
  }
  document.addEventListener("htmx:afterSettle", function () {
    var t = document.getElementById("nav-toggle");
    if (t) t.checked = false;
    syncNav();
    scrollChat();
  });
  window.addEventListener("popstate", syncNav);

  // AI providers: a chain slot autocompletes from the model list of the provider it selects.
  document.addEventListener("change", function (e) {
    var sel = e.target;
    if (!sel || !sel.getAttribute || !sel.getAttribute("data-model-list")) return;
    var input = document.getElementById(sel.getAttribute("data-model-list"));
    if (input) input.setAttribute("list", "models-" + sel.value);
  });
  document.addEventListener("change", function (e) {
    var sel = e.target;
    if (!sel || sel.name !== "provider_id" || !sel.form || !sel.form.classList.contains("test-form")) return;
    var input = sel.form.querySelector("[name=model]");
    if (input) input.setAttribute("list", "models-" + sel.value);
  });

  // Avatars: if a picture fails (no Gravatar, expired provider URL), reveal the initials.
  document.addEventListener("error", function (e) {
    var t = e.target;
    if (t && t.tagName === "IMG" && t.hasAttribute("data-avatar")) t.classList.add("failed");
  }, true);

  // Fade server-rendered flash toasts.
  document.addEventListener("DOMContentLoaded", function () {
    scrollChat();
    document.querySelectorAll("#toasts .toast").forEach(function (el) {
      setTimeout(function () { el.classList.add("hide"); }, 3800);
    });
  });
})();
