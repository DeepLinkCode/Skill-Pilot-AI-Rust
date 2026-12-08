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
    // A link owns its whole section: /library also covers /library/16/lessons/6.
    var path = location.pathname;
    document.querySelectorAll(".nav-link").forEach(function (a) {
      var href = a.getAttribute("href");
      var on = href === "/" ? path === "/" : path === href || path.indexOf(href + "/") === 0;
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
    if (input) { input.setAttribute("data-list", "models-" + sel.value); if (acInput === input) acClose(); }
  });
  document.addEventListener("change", function (e) {
    var sel = e.target;
    if (!sel || sel.name !== "provider_id" || !sel.form || !sel.form.classList.contains("test-form")) return;
    var input = sel.form.querySelector("[name=model]");
    if (input) { input.setAttribute("data-list", "models-" + sel.value); if (acInput === input) acClose(); }
  });

  // Avatars: if a picture fails (no Gravatar, expired provider URL), reveal the initials.
  document.addEventListener("error", function (e) {
    var t = e.target;
    if (t && t.tagName === "IMG" && t.hasAttribute("data-avatar")) t.classList.add("failed");
  }, true);

  // Themed autocomplete. Native <datalist> popups are drawn by the browser in the OS colour
  // scheme (black on a dark OS even in Light theme), so inputs with list= get our own combobox
  // built from the same <datalist> options. Without JS the native datalist still works.
  var acMenu = null, acInput = null, acItems = [], acIndex = -1;
  function acInit(root) {
    (root || document).querySelectorAll("input[list]").forEach(function (input) {
      input.setAttribute("data-list", input.getAttribute("list"));
      input.removeAttribute("list");
      input.setAttribute("role", "combobox");
      input.setAttribute("aria-autocomplete", "list");
      input.setAttribute("aria-expanded", "false");
      input.setAttribute("autocomplete", "off");
      // The menu sits inside a relative wrapper around the input, so no positioning numbers
      // are needed (the CSP forbids inline styles). Wrapping up front keeps the layout stable.
      if (!input.parentElement.classList.contains("ac-wrap")) {
        var wrap = document.createElement("span");
        wrap.className = "ac-wrap";
        input.parentElement.insertBefore(wrap, input);
        wrap.appendChild(input);
      }
    });
  }
  function acClose() {
    if (acMenu) acMenu.remove();
    if (acInput) acInput.setAttribute("aria-expanded", "false");
    acMenu = null; acInput = null; acItems = []; acIndex = -1;
  }
  function acPick(i) {
    if (!acInput || !acItems[i]) return;
    var input = acInput;
    input.value = acItems[i].value;
    acClose();
    input.dispatchEvent(new Event("change", { bubbles: true }));
    input.focus();
  }
  function acHighlight(i) {
    if (!acMenu) return;
    acIndex = i;
    acMenu.querySelectorAll(".ac-item").forEach(function (el, j) {
      el.classList.toggle("on", j === i);
      el.setAttribute("aria-selected", j === i ? "true" : "false");
      if (j === i) el.scrollIntoView({ block: "nearest" });
    });
  }
  // showAll lists every option (click, ArrowDown) like a dropdown and highlights the current
  // value; typing filters.
  function acOpen(input, showAll) {
    var dl = document.getElementById(input.getAttribute("data-list") || "");
    if (!dl || !input.parentElement.classList.contains("ac-wrap")) { acClose(); return; }
    var cur = input.value.trim().toLowerCase();
    var q = showAll ? "" : cur;
    var opts = Array.prototype.slice.call(dl.querySelectorAll("option")).map(function (o) {
      return { value: o.value, label: (o.textContent || "").trim() };
    }).filter(function (o) { return !q || o.value.toLowerCase().indexOf(q) >= 0 || o.label.toLowerCase().indexOf(q) >= 0; });
    if (!showAll) opts = opts.slice(0, 50);
    if (!opts.length && !(showAll && dl.getAttribute("data-empty"))) { acClose(); return; }
    if (!acMenu || acInput !== input) {
      acClose();
      acMenu = document.createElement("ul");
      acMenu.className = "ac-menu";
      acMenu.setAttribute("role", "listbox");
      input.parentElement.appendChild(acMenu);
      acInput = input;
      input.setAttribute("aria-expanded", "true");
    }
    acItems = opts;
    acMenu.textContent = "";
    var sel = -1;
    if (!opts.length) {
      var hint = document.createElement("li");
      hint.className = "ac-empty";
      hint.textContent = dl.getAttribute("data-empty");
      acMenu.appendChild(hint);
    }
    opts.forEach(function (o, i) {
      var li = document.createElement("li");
      li.className = "ac-item";
      li.setAttribute("role", "option");
      var v = document.createElement("span"); v.className = "ac-value"; v.textContent = o.value; li.appendChild(v);
      if (o.label && o.label !== o.value) { var l = document.createElement("span"); l.className = "ac-label"; l.textContent = o.label; li.appendChild(l); }
      li.addEventListener("mousedown", function (e) { e.preventDefault(); acPick(i); });
      acMenu.appendChild(li);
      if (cur && o.value.toLowerCase() === cur) sel = i;
    });
    acIndex = -1;
    if (sel >= 0) acHighlight(sel);
  }
  function acTarget(t) { return t && t.tagName === "INPUT" && t.hasAttribute("data-list") ? t : null; }
  document.addEventListener("DOMContentLoaded", function () { acInit(document); });
  document.addEventListener("htmx:load", function (e) { acInit(e.target); });
  // Click toggles the full list, like a dropdown.
  document.addEventListener("click", function (e) {
    var t = acTarget(e.target);
    if (!t) return;
    if (acMenu && acInput === t) acClose(); else acOpen(t, true);
  });
  document.addEventListener("input", function (e) { var t = acTarget(e.target); if (t) acOpen(t, false); });
  document.addEventListener("focusout", function (e) {
    var t = acTarget(e.target);
    if (t) setTimeout(function () { if (document.activeElement !== t && acInput === t) acClose(); }, 120);
  });
  document.addEventListener("keydown", function (e) {
    var t = acTarget(e.target);
    if (!t) return;
    if (!acMenu || acInput !== t) {
      if (e.key === "ArrowDown" || (e.altKey && e.key === "ArrowDown")) { e.preventDefault(); acOpen(t, true); }
      return;
    }
    if (e.key === "ArrowDown") { e.preventDefault(); acHighlight(Math.min(acIndex + 1, acItems.length - 1)); }
    else if (e.key === "ArrowUp") { e.preventDefault(); acHighlight(Math.max(acIndex - 1, 0)); }
    else if (e.key === "Enter" && acIndex >= 0) { e.preventDefault(); acPick(acIndex); }
    else if (e.key === "Escape" || e.key === "Tab") { acClose(); }
  });
  window.addEventListener("resize", acClose);
  document.addEventListener("htmx:beforeSwap", acClose);

  // Assignment forms: once a solution is evaluated the button stays disabled until the text
  // changes, so the same answer is not resubmitted (the server also de-duplicates it).
  function evalButton(form) { return form && form.querySelector("button[type=submit][data-idle]"); }
  document.addEventListener("input", function (e) {
    var form = e.target && e.target.form;
    var btn = form && form.hasAttribute("data-eval-form") && evalButton(form);
    if (!btn) return;
    var changed = e.target.value.trim() !== (form.getAttribute("data-evaluated") || e.target.defaultValue).trim();
    btn.disabled = !changed;
    btn.textContent = changed ? btn.getAttribute("data-idle") : btn.getAttribute("data-done");
  });
  document.addEventListener("htmx:afterRequest", function (e) {
    var form = e.detail.elt;
    if (!form || !form.hasAttribute || !form.hasAttribute("data-eval-form") || !e.detail.successful) return;
    var btn = evalButton(form), field = form.querySelector("textarea[name=content]");
    if (field) form.setAttribute("data-evaluated", field.value);
    // htmx re-enables hx-disabled-elt after the request; disable again on the next tick.
    setTimeout(function () { if (btn) { btn.disabled = true; btn.textContent = btn.getAttribute("data-done"); } }, 0);
  });

  // Tutorial reader: a reading-progress bar for the lesson, arrow keys for previous/next lesson,
  // and copy buttons on code blocks.
  function readProgress() {
    var bar = document.getElementById("read-progress");
    var lesson = document.getElementById("lesson");
    if (!bar || !lesson) return;
    var r = lesson.getBoundingClientRect();
    var span = r.height - window.innerHeight;
    var pct = span <= 0 ? 100 : Math.min(100, Math.max(0, (-r.top / span) * 100));
    bar.value = Math.round(pct);
  }
  window.addEventListener("scroll", readProgress, { passive: true });
  window.addEventListener("resize", readProgress);
  document.addEventListener("DOMContentLoaded", readProgress);
  document.addEventListener("htmx:load", readProgress);
  document.addEventListener("keydown", function (e) {
    if (e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return;
    if (e.key !== "ArrowLeft" && e.key !== "ArrowRight") return;
    var t = e.target;
    if (t && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName))) return;
    var link = document.querySelector(".lesson-nav a[data-nav='" + (e.key === "ArrowLeft" ? "prev" : "next") + "']");
    if (link) { e.preventDefault(); link.click(); }
  });
  document.addEventListener("click", function (e) {
    var btn = e.target && e.target.closest ? e.target.closest("[data-copy]") : null;
    if (!btn) return;
    var block = btn.closest(".code-block");
    var code = block ? block.querySelector("pre") : null;
    if (!code || !navigator.clipboard) return;
    navigator.clipboard.writeText(code.textContent).then(function () {
      btn.textContent = "Copied";
      setTimeout(function () { btn.textContent = "Copy"; }, 1500);
    }, function () { showToast("Could not copy to the clipboard.", "error"); });
  });

  // Fade server-rendered flash toasts.
  document.addEventListener("DOMContentLoaded", function () {
    scrollChat();
    document.querySelectorAll("#toasts .toast").forEach(function (el) {
      setTimeout(function () { el.classList.add("hide"); }, 3800);
    });
  });
})();
