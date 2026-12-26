/*
 * The dashboard's small extras. The server draws every page (crates/hindsight-server/src/dashboard)
 * and each tab has its own address; this only adds what plain HTML can't do:
 *   - readouts while you point at a chart (the donut, the calendar, effort columns, the timeline,
 *     Usage's token columns, which the arrow keys walk too),
 *   - the project search filtering as you type (the server still draws the rows),
 *   - the pills that jump between days in a project's work log,
 *   - the snapshot viewer, and keyboard shortcuts: "/" searches projects, left and right step
 *     through recaps,
 *   - Settings: saving the profile, renaming and signing out computers, the theme, and
 *     dropdowns of our own (a native <select> opens the system's unstyled menu).
 * Nothing here animates: the app's motion is all in dashboard.css, keyed off the classes set here.
 */

const pad = (n) => String(n).padStart(2, "0");
const localDate = (s) => {
  const [y, m, d] = s.split("-").map(Number);
  return new Date(y, m - 1, d);
};
const shortDay = (s) =>
  localDate(s).toLocaleDateString("en-GB", {
    weekday: "short",
    day: "numeric",
    month: "short",
  });
const esc = (s) =>
  String(s ?? "").replace(
    /[&<>"']/g,
    (c) =>
      ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[
        c
      ],
  );

function dur(seconds) {
  const minutes = Math.floor(Math.max(0, seconds) / 60);
  const h = Math.floor(minutes / 60);
  return h > 0 ? `${h}h ${pad(minutes % 60)}m` : `${minutes % 60}m`;
}

// ---- readouts while pointing ------------------------------------------------------------------

document.querySelectorAll("[data-hover-list]").forEach((list) =>
  list.querySelectorAll("li").forEach((li) => {
    li.addEventListener("pointerenter", () => {
      list.classList.add("has-focus");
      li.classList.add("on");
    });
    li.addEventListener("pointerleave", () => {
      list.classList.remove("has-focus");
      li.classList.remove("on");
    });
  }),
);

document.querySelectorAll("[data-donut]").forEach((box) => {
  const value = box.querySelector(".ds-donut__value"),
    what = box.querySelector(".ds-donut__what");
  const legend = [...box.querySelectorAll(".ds-legend li")];
  const focus = (k) => {
    const li = legend.find((x) => x.dataset.k === k);
    value.textContent = dur(
      li ? Number(li.dataset.v) : Number(box.dataset.total),
    );
    what.textContent = li ? li.dataset.label : "effort";
    box.querySelectorAll(".seg").forEach((c) => {
      c.classList.toggle("on", c.dataset.k === k);
      c.classList.toggle("dim", !!k && c.dataset.k !== k);
    });
    legend.forEach((x) => x.classList.toggle("on", x.dataset.k === k));
  };
  box.querySelectorAll("[data-k]").forEach((n) => {
    n.addEventListener("pointerenter", () => focus(n.dataset.k));
    n.addEventListener("pointerleave", () => focus(null));
  });
});

document.querySelectorAll("[data-cal]").forEach((box) => {
  const readout = box.querySelector(".ds-cal__readout");
  box.querySelectorAll(".ds-day[data-d]").forEach((n) => {
    n.addEventListener("pointerenter", () => {
      n.classList.add("on");
      const s = Number(n.dataset.s);
      readout.innerHTML = `<b>${esc(shortDay(n.dataset.d))}</b> · ${s ? `${dur(s)} counted` : "Nothing counted"}`;
    });
    n.addEventListener("pointerleave", () => {
      n.classList.remove("on");
      readout.innerHTML = box.dataset.idle;
    });
  });
  // On a phone the year scrolls sideways; start at today.
  const scroll = box.querySelector(".ds-cal__scroll");
  scroll.scrollLeft = scroll.scrollWidth;
});

document.querySelectorAll("[data-ecols]").forEach((box) => {
  const read = box.querySelector(".ds-ecols__read"),
    cols = box.querySelector(".ds-ecols__cols");
  box.querySelectorAll(".ds-ecol").forEach((c) => {
    c.addEventListener("pointerenter", () => {
      cols.classList.add("has-focus");
      c.classList.add("on");
      read.innerHTML = c.dataset.read;
    });
    c.addEventListener("pointerleave", () => {
      cols.classList.remove("has-focus");
      c.classList.remove("on");
      read.innerHTML = box.dataset.idle;
    });
  });
});

// Usage's tokens per day: the readout and the legend under the columns show the column under the
// pointer (its exact count of each kind), or the range when nothing is. Focused, the arrow keys
// walk the columns, so it reads without a pointer too.
document.querySelectorAll("[data-ucols]").forEach((box) => {
  const read = box.querySelector(".ds-ucols__read"),
    cols = box.querySelector(".ds-ucols__cols");
  const all = [...box.querySelectorAll(".ds-ucol")];
  const legend = [...box.querySelectorAll(".ds-ucols__legend li")];
  let at = null;
  const show = (i) => {
    at = i;
    const c = i === null ? null : all[i];
    cols.classList.toggle("has-focus", !!c);
    all.forEach((x) => x.classList.toggle("on", x === c));
    read.innerHTML = c ? c.dataset.read : box.dataset.idle;
    const k = c ? c.dataset.k.split(",").map(Number) : null;
    legend.forEach((li) => {
      const val = li.querySelector(".val");
      val.textContent = k
        ? k[Number(li.dataset.i)].toLocaleString("en-US")
        : val.dataset.idle;
    });
  };
  all.forEach((c, i) => {
    c.addEventListener("pointerenter", () => show(i));
    c.addEventListener("pointerleave", () => show(null));
  });
  cols.addEventListener("blur", () => show(null));
  cols.addEventListener("keydown", (e) => {
    const n = all.length,
      step = { ArrowLeft: -1, ArrowRight: 1, Home: -n, End: n }[e.key];
    if (!n || step === undefined) return;
    e.preventDefault();
    show(Math.max(0, Math.min(n - 1, (at ?? n) + step)));
  });
});

// Long lists (the day's sessions, its notes) scroll inside a window, newest first, so it opens on
// the latest entry at the top, and fades at whichever edge has more beyond it.
document.querySelectorAll("[data-scroll]").forEach((box) => {
  const fades = () => {
    box.classList.toggle("has-less", box.scrollTop > 2);
    box.classList.toggle(
      "has-more",
      box.scrollTop + box.clientHeight < box.scrollHeight - 2,
    );
  };
  fades();
  box.addEventListener("scroll", fades, { passive: true });
  if ("ResizeObserver" in window) new ResizeObserver(fades).observe(box);
});

document.querySelectorAll("[data-tl]").forEach((box) => {
  const scroller = box.querySelector("[data-scroll]");
  // Pointing at a block on the track brings its row into the window (the window only, never the page).
  const reveal = (li) => {
    if (!scroller || !li) return;
    const top = li.offsetTop - scroller.offsetTop,
      bottom = top + li.offsetHeight;
    if (top < scroller.scrollTop) scroller.scrollTop = top;
    else if (bottom > scroller.scrollTop + scroller.clientHeight)
      scroller.scrollTop = bottom - scroller.clientHeight;
  };
  const pair = (i, on) =>
    box
      .querySelectorAll(`[data-i="${i}"]`)
      .forEach((n) => n.classList.toggle("is-active", on));
  box.querySelectorAll("[data-i]").forEach((n) => {
    n.addEventListener("pointerenter", () => {
      pair(n.dataset.i, true);
      if (n.matches(".ds-tl__block"))
        reveal(box.querySelector(`li[data-i="${n.dataset.i}"]`));
    });
    n.addEventListener("pointerleave", () => pair(n.dataset.i, false));
  });
});

// A Slack picture that doesn't load gives way to the initial.
document.querySelectorAll(".ds-avatar[data-initial] img").forEach((img) => {
  const fallback = () => {
    img.parentElement.textContent = img.parentElement.dataset.initial;
  };
  if (img.complete && !img.naturalWidth) fallback();
  else img.addEventListener("error", fallback);
});

// ---- the project search -------------------------------------------------------------------------

const search = document.querySelector("[data-search]");
if (search) {
  const input = search.querySelector('input[name="q"]');
  const list = document.querySelector("[data-plist]");
  const status = document.querySelector("[data-match-status]");
  let timer = 0,
    asked = 0;
  const redraw = async () => {
    const params = new URLSearchParams(new FormData(search));
    if (!input.value.trim()) params.delete("q");
    const address = `/projects${params.toString() ? `?${params}` : ""}`;
    history.replaceState(null, "", address);
    params.set("part", "rows");
    const n = ++asked;
    try {
      const res = await fetch(`/projects?${params}`, {
        credentials: "same-origin",
      });
      if (!res.ok || n !== asked) return;
      list.innerHTML = await res.text();
      status.textContent = list.firstElementChild?.dataset.status ?? "";
    } catch {
      /* offline: the rows stay */
    }
  };
  input.addEventListener("input", () => {
    clearTimeout(timer);
    timer = setTimeout(redraw, 120);
  });
  input.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && input.value) {
      e.preventDefault();
      input.value = "";
      redraw();
    }
  });
  // Enter opens the first match, as in the app.
  search.addEventListener("submit", (e) => {
    const first = list.querySelector(".ds-prow__link");
    if (first) {
      e.preventDefault();
      location.href = first.href;
    }
  });
}

addEventListener("keydown", (e) => {
  if (e.ctrlKey || e.metaKey || e.altKey) return;
  const t = e.target;
  if (t && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName)))
    return;
  if (e.key === "/" && search) {
    e.preventDefault();
    const i = search.querySelector('input[name="q"]');
    i.focus();
    i.select();
  }
  if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
    const step = document.querySelector(
      `.ds-stepper a[data-step="${e.key === "ArrowLeft" ? -1 : 1}"]`,
    );
    if (step) location.href = step.href;
  }
});

// ---- a project's work log: which day is at the top, and where the pills go ---------------------

const CHEVRON = (dir) =>
  `<svg class="chev chev-${dir}" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="${dir === "up" ? "M4 10l4-4 4 4" : "M4 6l4 4 4-4"}"/></svg>`;

document.querySelectorAll("[data-log]").forEach((box) => {
  const scroller = box.querySelector(".ds-log__scroller");
  const days = [...box.querySelectorAll(".ds-log__days > .day")];
  const top = box.querySelector(".ds-log__top"),
    fade = box.querySelector(".ds-log__fade");
  const prevBtn = top.querySelector("button"),
    nextBtn = fade.querySelector("button");
  let prev = null,
    next = null;
  const label = (i, dir) =>
    `${CHEVRON(dir)}${esc(days[i].dataset.label)}${days[i].dataset.dur ? `<span class="mono jump-dur">${esc(days[i].dataset.dur)}</span>` : ""}`;

  function measure() {
    const t = scroller.scrollTop;
    // A day whose heading is within a heading's height of the top counts as the current one.
    let idx = 0;
    for (let k = 0; k < days.length; k++) {
      if (days[k].offsetTop <= t + 44) idx = k;
      else break;
    }
    const mid = !!days[idx] && t > days[idx].offsetTop + 4;
    const atTop = t <= 4;
    const atEnd = t + scroller.clientHeight >= scroller.scrollHeight - 4;
    const p = atTop ? null : mid ? idx : Math.max(0, idx - 1);
    const n = atEnd || idx + 1 >= days.length ? null : idx + 1;
    if (p !== prev) {
      prev = p;
      top.classList.toggle("is-hidden", p === null);
      top.inert = p === null;
      if (p !== null) {
        prevBtn.innerHTML = label(p, "up");
        prevBtn.setAttribute("aria-label", `Back to ${days[p].dataset.label}`);
      }
    }
    if (n !== next) {
      next = n;
      fade.classList.toggle("is-hidden", n === null);
      fade.inert = n === null;
      if (n !== null) {
        nextBtn.innerHTML = label(n, "down");
        nextBtn.setAttribute("aria-label", `On to ${days[n].dataset.label}`);
      }
    }
  }
  // The pills glide to their day, as in the app; at once with reduced motion.
  const go = (i) => {
    if (i === null || !days[i]) return;
    const reduce = matchMedia("(prefers-reduced-motion: reduce)").matches;
    scroller.scrollTo({
      top: days[i].offsetTop,
      behavior: reduce ? "auto" : "smooth",
    });
  };
  prevBtn.addEventListener("click", () => go(prev));
  nextBtn.addEventListener("click", () => go(next));
  scroller.addEventListener("scroll", measure, { passive: true });
  // The window's height follows the card, so measure again when it changes.
  new ResizeObserver(measure).observe(scroller);
  measure();
});

// ---- the snapshot viewer ----------------------------------------------------------------------

const snapData = document.getElementById("ds-snaps");
if (snapData) {
  const order = JSON.parse(snapData.textContent);
  const viewer = document.createElement("dialog");
  viewer.className = "ds-viewer";
  viewer.setAttribute("aria-labelledby", "ds-viewer-title");
  document.body.append(viewer);
  let at = -1;

  const arrow = (d, label, path) =>
    order.length > 1
      ? `<button class="ds-v-icon ds-v-step" type="button" data-vstep="${d}" aria-label="${label}"><svg viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="${path}"/></svg></button>`
      : "";
  const paint = () => {
    const s = order[at];
    viewer.innerHTML = `<header class="ds-v-bar"><div class="ds-v-title"><h2 id="ds-viewer-title">${esc(s.project)}</h2><span class="mono">${esc(s.day)} · ${esc(s.at)}</span></div>
        <div class="ds-v-actions"><span class="mono ds-v-count">${at + 1} / ${order.length}</span><button class="ds-v-icon" type="button" data-vclose aria-label="Close"><svg viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" aria-hidden="true"><path d="M5 5l10 10M15 5 5 15"/></svg></button></div></header>
      <div class="ds-v-stage">${arrow(-1, "Previous snapshot", "M12 4.5 6.5 10l5.5 5.5")}<div class="ds-v-picture">${s.picture ? `<img src="/api/v1/snapshots/${s.picture}/full.jpg" alt="Your screen on ${esc(s.day)} at ${esc(s.at)}, ${esc(s.project)}" decoding="async" draggable="false">` : s.frame}</div>${arrow(1, "Next snapshot", "M8 4.5 13.5 10 8 15.5")}</div>
      <footer class="ds-v-foot mono"><span>${esc(s.ref)}</span>${s.files ? `<span>${esc(s.files)}</span>` : ""}<span>Session ${esc(s.window)}</span>${s.verified ? "<span>Picture verified at capture time</span>" : ""}</footer>`;
    viewer
      .querySelector("[data-vclose]")
      .addEventListener("click", () => viewer.close());
    viewer
      .querySelectorAll("[data-vstep]")
      .forEach((b) =>
        b.addEventListener("click", () => step(Number(b.dataset.vstep))),
      );
  };
  const step = (d) => {
    at = (at + d + order.length) % order.length;
    paint();
    viewer.querySelector(`[data-vstep="${d}"]`)?.focus();
  };
  viewer.addEventListener("click", (e) => {
    if (e.target === viewer) viewer.close();
  });
  viewer.addEventListener("keydown", (e) => {
    if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
      e.preventDefault();
      e.stopPropagation();
      step(e.key === "ArrowLeft" ? -1 : 1);
    }
  });
  document.querySelectorAll("[data-shot]").forEach((b) =>
    b.addEventListener("click", (e) => {
      const i = order.findIndex((s) => String(s.ts) === b.dataset.shot);
      if (i < 0) return;
      e.preventDefault();
      at = i;
      paint();
      if (!viewer.open) viewer.showModal();
    }),
  );
}

// ---- settings --------------------------------------------------------------------------------
// The forms and switches on /settings save through the API the app uses (PATCH /api/v1/me and
// friends, crates/hindsight-server/src/profile.rs), with the session cookie. Errors show under
// their field or in the card's status line, in the server's own words.

async function api(method, path, body) {
  const res = await fetch(path, {
    method,
    headers: body ? { "content-type": "application/json" } : {},
    body: body ? JSON.stringify(body) : undefined,
    credentials: "same-origin",
  });
  if (res.ok) return res.status === 204 ? null : res.json().catch(() => null);
  const said = await res.json().catch(() => null);
  throw new Error(
    said?.error || `The server said ${res.status}. Try again in a minute.`,
  );
}

function say(el, text, kind) {
  if (!el) return;
  el.textContent = text;
  el.classList.toggle("is-error", kind === "error");
  el.classList.toggle("is-ok", kind === "ok");
}

// Countries and time zones are named by the browser (Intl), so the page sends only the codes.
const COUNTRY_CODES =
  "AD AE AF AG AI AL AM AO AQ AR AS AT AU AW AX AZ BA BB BD BE BF BG BH BI BJ BL BM BN BO BQ BR BS BT BV BW BY BZ CA CC CD CF CG CH CI CK CL CM CN CO CR CU CV CW CX CY CZ DE DJ DK DM DO DZ EC EE EG EH ER ES ET FI FJ FK FM FO FR GA GB GD GE GF GG GH GI GL GM GN GP GQ GR GS GT GU GW GY HK HM HN HR HT HU ID IE IL IM IN IO IQ IR IS IT JE JM JO JP KE KG KH KI KM KN KP KR KW KY KZ LA LB LC LI LK LR LS LT LU LV LY MA MC MD ME MF MG MH MK ML MM MN MO MP MQ MR MS MT MU MV MW MX MY MZ NA NC NE NF NG NI NL NO NP NR NU NZ OM PA PE PF PG PH PK PL PM PN PR PS PT PW PY QA RE RO RS RU RW SA SB SC SD SE SG SH SI SJ SK SL SM SN SO SR SS ST SV SX SY SZ TC TD TF TG TH TJ TK TL TM TN TO TR TT TV TW TZ UA UG UM US UY UZ VA VC VE VG VI VN VU WF WS YE YT ZA ZM ZW".split(
    " ",
  );
const regionNames = (() => {
  try {
    return new Intl.DisplayNames(["en"], { type: "region" });
  } catch {
    return null;
  }
})();
const countryOf = (code) => regionNames?.of(code) ?? code;
const browserZone = (() => {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone;
  } catch {
    return "";
  }
})();

function zoneOffset(zone, at) {
  try {
    return (
      new Intl.DateTimeFormat("en-GB", {
        timeZone: zone,
        timeZoneName: "shortOffset",
      })
        .formatToParts(at)
        .find((p) => p.type === "timeZoneName")?.value ?? ""
    );
  } catch {
    return "";
  }
}

document.querySelectorAll("[data-country-name]").forEach((el) => {
  el.textContent = countryOf(el.dataset.countryName);
});

document.querySelectorAll("select[data-fill]").forEach((sel) => {
  const keep = sel.dataset.value || "";
  const first = sel.options[0];
  sel.innerHTML = "";
  sel.append(first);
  if (sel.dataset.fill === "countries") {
    COUNTRY_CODES.map((code) => ({ code, name: countryOf(code) }))
      .sort((a, b) => a.name.localeCompare(b.name, "en"))
      .forEach(({ code, name }) => sel.append(new Option(name, code)));
  } else {
    const at = new Date();
    const zones =
      typeof Intl.supportedValuesOf === "function"
        ? Intl.supportedValuesOf("timeZone")
        : [browserZone];
    if (keep && !zones.includes(keep)) zones.push(keep);
    const groups = new Map();
    for (const id of zones) {
      const slash = id.indexOf("/");
      const region = slash > 0 ? id.slice(0, slash) : "Other";
      const place = (slash > 0 ? id.slice(slash + 1) : id)
        .replaceAll("_", " ")
        .replaceAll("/", ", ");
      if (!groups.has(region)) groups.set(region, []);
      groups
        .get(region)
        .push(new Option(`${place} (${zoneOffset(id, at)})`, id));
    }
    [...groups.keys()].sort().forEach((region) => {
      const g = document.createElement("optgroup");
      g.label = region;
      g.append(...groups.get(region));
      sel.append(g);
    });
  }
  sel.value = keep;
});

const profileForm = document.querySelector("[data-profile-form]");
if (profileForm) {
  const fields = ["display_name", "username", "country", "timezone"];
  const input = (name) => profileForm.elements.namedItem(name);
  const status = profileForm.querySelector("[data-status]");
  const save = profileForm.querySelector("[data-save]");
  const useZone = profileForm.querySelector("[data-use-zone]");
  const initial = (name) =>
    profileForm.dataset[
      `initial${name === "display_name" ? "Display_name" : name[0].toUpperCase() + name.slice(1)}`
    ] ?? "";
  const value = (name) => {
    const v = input(name).value.trim();
    return name === "username" ? v.toLowerCase() : v;
  };
  const changes = () => {
    const out = {};
    for (const f of fields)
      if (!input(f).disabled && value(f) !== initial(f)) out[f] = value(f);
    return out;
  };
  const fieldError = (name, text) => {
    const note = document.getElementById(`st-${name}-note`);
    const box = input(name).closest(".ds-st-input");
    if (note && note.dataset.note !== undefined) {
      note.textContent = text || note.dataset.note;
      note.classList.toggle("is-error", !!text);
    }
    box?.setAttribute("data-invalid", text ? "true" : "false");
    input(name).setAttribute("aria-invalid", text ? "true" : "false");
  };
  const refreshState = () => {
    save.disabled = Object.keys(changes()).length === 0;
    if (useZone) {
      useZone.hidden = !browserZone || input("timezone").value === browserZone;
      useZone.textContent = `Use this browser’s (${browserZone.split("/").pop().replaceAll("_", " ")})`;
    }
  };
  profileForm.addEventListener("input", refreshState);
  profileForm.addEventListener("change", refreshState);
  useZone?.addEventListener("click", () => {
    input("timezone").value = browserZone;
    refreshState();
  });
  refreshState();

  profileForm.addEventListener("submit", async (e) => {
    e.preventDefault();
    const body = changes();
    if (!Object.keys(body).length) return;
    // Checked on Save, never while typing; the server checks the same again.
    fieldError("display_name", "");
    fieldError("username", "");
    let bad = null;
    if ([...(body.display_name ?? "")].length > 48) {
      fieldError("display_name", "Display names are at most 48 characters.");
      bad ??= "display_name";
    }
    if ("username" in body) {
      const u = body.username;
      const why =
        u.length < 2
          ? "Usernames are at least 2 characters."
          : u.length > 32
            ? "Usernames are at most 32 characters."
            : !/^[a-z0-9](?:[a-z0-9]|[-_](?=[a-z0-9]))*$/.test(u)
              ? "Use lowercase letters, numbers, - and _, not at the start or end."
              : null;
      if (why) {
        fieldError("username", why);
        bad ??= "username";
      }
    }
    if (bad) {
      input(bad).focus();
      say(status, "Fix the field marked in red.", "error");
      return;
    }
    save.disabled = true;
    const slow = setTimeout(() => say(status, "Saving…"), 300);
    try {
      await api("PATCH", "/api/v1/me", body);
      say(status, "Saved.", "ok");
      // The sidebar and the card above show the new name after a reload.
      setTimeout(() => location.reload(), 500);
    } catch (err) {
      if (/username/i.test(err.message)) {
        fieldError("username", err.message);
        input("username").focus();
        say(status, "Fix the field marked in red.", "error");
      } else say(status, err.message, "error");
      save.disabled = false;
    } finally {
      clearTimeout(slow);
    }
  });
}

// Theme: kept in this browser under the same key as the app; html[data-theme] turns at once.
const themeRadios = [...document.querySelectorAll("[data-theme-choice]")];
if (themeRadios.length) {
  const stored = () => {
    try {
      const t = localStorage.getItem("hs-theme");
      return t === "light" || t === "dark" ? t : "system";
    } catch {
      return "system";
    }
  };
  const apply = (choice) => {
    const dark =
      choice === "dark" ||
      (choice === "system" &&
        matchMedia("(prefers-color-scheme: dark)").matches);
    document.documentElement.dataset.theme = dark ? "dark" : "light";
  };
  const current = stored();
  themeRadios.forEach((r) => {
    r.checked = r.value === current;
  });
  themeRadios.forEach((r) =>
    r.addEventListener("change", () => {
      try {
        if (r.value === "system") localStorage.removeItem("hs-theme");
        else localStorage.setItem("hs-theme", r.value);
      } catch {}
      apply(r.value);
    }),
  );
}
// "System" follows the computer as it changes, on every page.
matchMedia("(prefers-color-scheme: dark)").addEventListener("change", (e) => {
  let t = null;
  try {
    t = localStorage.getItem("hs-theme");
  } catch {}
  if (t !== "light" && t !== "dark")
    document.documentElement.dataset.theme = e.matches ? "dark" : "light";
});

document.querySelectorAll("[data-device]").forEach((row) => {
  const id = row.dataset.device;
  const actions = row.querySelector("[data-device-actions]");
  const rename = row.querySelector("[data-rename]");
  const revoke = row.querySelector("[data-revoke]");
  const error = row.querySelector("[data-row-error]");
  const nameEl = row.querySelector("[data-device-name]");
  const field = rename.querySelector("input");
  const showError = (text) => {
    error.textContent = text;
    error.hidden = !text;
  };
  const close = () => {
    rename.hidden = true;
    revoke.hidden = true;
    actions.hidden = false;
  };

  row.querySelector("[data-rename-open]").addEventListener("click", () => {
    showError("");
    actions.hidden = true;
    revoke.hidden = true;
    rename.hidden = false;
    field.value = nameEl.textContent;
    field.select();
  });
  row.querySelector("[data-rename-cancel]").addEventListener("click", close);
  field.addEventListener("keydown", (e) => {
    if (e.key === "Escape") close();
  });
  rename.addEventListener("submit", async (e) => {
    e.preventDefault();
    const name = field.value.trim();
    if (!name) {
      showError("Give the computer a name.");
      field.focus();
      return;
    }
    try {
      await api("PATCH", `/api/v1/devices/${id}`, { name });
      nameEl.textContent = name;
      showError("");
      close();
    } catch (err) {
      showError(err.message);
    }
  });

  row.querySelector("[data-revoke-open]").addEventListener("click", () => {
    showError("");
    rename.hidden = true;
    revoke.hidden = false;
    revoke.querySelector("[data-revoke-yes]").focus();
  });
  row.querySelector("[data-revoke-no]").addEventListener("click", close);
  revoke
    .querySelector("[data-revoke-yes]")
    .addEventListener("click", async (e) => {
      e.currentTarget.disabled = true;
      e.currentTarget.textContent = "Signing out…";
      try {
        await api("DELETE", `/api/v1/devices/${id}`);
        row.remove();
      } catch (err) {
        showError(err.message);
        e.currentTarget.disabled = false;
        e.currentTarget.textContent = "Sign it out";
      }
    });
});

// Settings, Privacy: each switch names the profile field it turns on and off.
document.querySelectorAll("[data-share]").forEach((sw) =>
  sw.addEventListener("click", async () => {
    const status = sw.closest(".ds-card").querySelector("[data-status]");
    const next = sw.getAttribute("aria-checked") !== "true";
    sw.disabled = true;
    say(status, "");
    try {
      const p = await api("PATCH", "/api/v1/me", { [sw.dataset.share]: next });
      sw.setAttribute("aria-checked", String(!!p?.[sw.dataset.share]));
    } catch (err) {
      say(status, err.message, "error");
    } finally {
      sw.disabled = false;
    }
  }),
);

document.querySelectorAll("[data-slack-refresh]").forEach((b) =>
  b.addEventListener("click", async () => {
    const status = b.closest(".ds-st-conn").querySelector("[data-status]");
    b.disabled = true;
    b.textContent = "Copying…";
    try {
      await api("POST", "/api/v1/me/slack");
      say(status, "Your name and picture now match Slack.", "ok");
      setTimeout(() => location.reload(), 700);
    } catch (err) {
      say(status, err.message, "error");
      b.disabled = false;
      b.textContent = "Use Slack name and picture";
    }
  }),
);

// ---- dropdowns ----------------------------------------------------------------------------------
// A <select data-pick> becomes a list of our own, like the desktop app's (SummaryPicker.svelte).
// The <select> stays, hidden, holding the value, so forms read it as before.

const CHECK =
  '<svg class="ds-pick__check" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M20 6 9 17l-5-5"/></svg>';

document.querySelectorAll("select[data-pick]").forEach((select, n) => {
  const box = select.closest(".ds-st-input");
  const uid = `pick${n}`;
  const label = document.querySelector(`label[for="${select.id}"]`);
  const button = document.createElement("button");
  button.type = "button";
  button.id = `${uid}-button`;
  button.className = "ds-pick__trigger";
  button.setAttribute("aria-haspopup", "listbox");
  button.setAttribute("aria-expanded", "false");
  button.setAttribute("aria-controls", `${uid}-menu`);
  button.innerHTML = `<span class="ds-pick__value" id="${uid}-value"></span>`;
  const chev = box.querySelector(".ds-st-chev");
  if (chev) button.append(chev);
  if (label) {
    label.id ||= `${uid}-label`;
    label.htmlFor = button.id;
    button.setAttribute("aria-labelledby", `${label.id} ${uid}-value`);
  }
  const menu = document.createElement("ul");
  menu.id = `${uid}-menu`;
  menu.className = "ds-pick__menu";
  menu.setAttribute("role", "listbox");
  menu.tabIndex = -1;
  if (label) menu.setAttribute("aria-labelledby", label.id);
  menu.hidden = true;
  select.hidden = true;
  select.tabIndex = -1;
  box.classList.add("ds-pick");
  box.prepend(button);
  box.append(menu);

  const opts = () => [...select.options];
  let active = 0;
  const sync = () => {
    button.firstElementChild.textContent =
      select.selectedOptions[0]?.textContent ?? "";
  };
  const mark = () =>
    menu.querySelectorAll("[role=option]").forEach((li, i) => {
      li.classList.toggle("is-active", i === active);
      if (i === active) {
        menu.setAttribute("aria-activedescendant", li.id);
        li.scrollIntoView({ block: "nearest" });
      }
    });
  const away = (e) => {
    if (!box.contains(e.target)) hide(false);
  };
  function show() {
    active = Math.max(0, select.selectedIndex);
    menu.innerHTML = opts()
      .map(
        (o, i) =>
          `<li id="${uid}-opt-${i}" role="option" class="ds-pick__option" aria-selected="${i === select.selectedIndex}"><span>${esc(o.textContent)}</span>${i === select.selectedIndex ? CHECK : ""}</li>`,
      )
      .join("");
    // Drops down unless the page ends first; then it opens upward.
    const r = box.getBoundingClientRect();
    const height = Math.min(opts().length * 40 + 10, 290);
    box.classList.toggle(
      "is-up",
      r.bottom + height > window.innerHeight - 12 && r.top > height,
    );
    menu.hidden = false;
    box.classList.add("is-open");
    button.setAttribute("aria-expanded", "true");
    mark();
    menu.focus();
    document.addEventListener("pointerdown", away, true);
  }
  function hide(refocus = true) {
    menu.hidden = true;
    box.classList.remove("is-open");
    button.setAttribute("aria-expanded", "false");
    document.removeEventListener("pointerdown", away, true);
    if (refocus) button.focus();
  }
  function choose(i) {
    hide();
    if (i === select.selectedIndex) return;
    select.selectedIndex = i;
    sync();
    select.dispatchEvent(new Event("change", { bubbles: true }));
  }
  button.addEventListener("click", () => (menu.hidden ? show() : hide()));
  button.addEventListener("keydown", (e) => {
    if (["ArrowDown", "ArrowUp", "Enter", " "].includes(e.key)) {
      e.preventDefault();
      show();
    }
  });
  menu.addEventListener("keydown", (e) => {
    const last = opts().length - 1;
    if (e.key === "ArrowDown") active = active >= last ? 0 : active + 1;
    else if (e.key === "ArrowUp") active = active <= 0 ? last : active - 1;
    else if (e.key === "Home") active = 0;
    else if (e.key === "End") active = last;
    else if (e.key === "Enter" || e.key === " ")
      return (e.preventDefault(), choose(active));
    else if (e.key === "Escape") return (e.preventDefault(), hide());
    else if (e.key === "Tab") return hide(false);
    else return;
    e.preventDefault();
    mark();
  });
  menu.addEventListener("pointermove", (e) => {
    const li = e.target.closest("[role=option]");
    if (!li) return;
    const i = [...menu.children].indexOf(li);
    if (i !== active) {
      active = i;
      mark();
    }
  });
  menu.addEventListener("click", (e) => {
    const li = e.target.closest("[role=option]");
    if (li) choose([...menu.children].indexOf(li));
  });
  select.addEventListener("change", sync);
  select.form?.addEventListener("reset", () => setTimeout(sync));
  sync();
});

// ---- API keys, OAuth apps and Connections (Settings) -----------------------------------------
// Rows the server draws and rows made just now share these. Confirming, and a secret shown once,
// open as a panel inside the row, as signing out a computer does: no browser dialogs.

/** A labelled secret with its Copy button. */
const credField = (label, value) =>
  `<div class="ds-st-cred"><span class="ds-st-cred__label">${esc(label)}</span><div class="ds-st-secret"><code class="mono">${esc(value)}</code><button type="button" class="btn btn--secondary btn--sm" data-copy>Copy</button></div></div>`;

/** The panel under a row with something to copy now, because it won't be shown again. */
function showOnce(row, title, fields) {
  row.querySelector("[data-once]")?.remove();
  const panel = document.createElement("div");
  panel.className = "ds-st-panel";
  panel.dataset.once = "";
  panel.innerHTML = `<p class="ds-st-panel__title">${esc(title)}</p><p class="ds-sub ds-sub--body">Copy it now: it won’t be shown again.</p>${fields.join("")}`;
  row.querySelector("[data-row-error]").before(panel);
  panel.querySelector("[data-copy]")?.focus();
}

document.addEventListener("click", async (e) => {
  const b = e.target.closest("[data-copy]");
  if (!b) return;
  try {
    await navigator.clipboard.writeText(
      b.dataset.copy || b.parentElement.querySelector("code").textContent,
    );
    b.textContent = "Copied";
    setTimeout(() => {
      b.textContent = "Copy";
    }, 2000);
  } catch {
    /* it stays selectable by hand */
  }
});

/**
 * A row's actions, each asking first in a panel: `asks` maps an action button's
 * `data-ask` to its question, answer and what to do on yes (which throws to show an error).
 */
function rowActions(row, asks) {
  const actions = row.querySelector("[data-row-actions]");
  const panel = row.querySelector("[data-confirm]");
  const error = row.querySelector("[data-row-error]");
  const title = panel.querySelector("[data-confirm-title]");
  const body = panel.querySelector("[data-confirm-body]");
  const yes = panel.querySelector("[data-confirm-yes]");
  let ask = null;
  const showError = (text) => {
    error.textContent = text;
    error.hidden = !text;
  };
  const close = () => {
    panel.hidden = true;
    actions.hidden = false;
    ask = null;
  };
  actions.querySelectorAll("[data-ask]").forEach((b) =>
    b.addEventListener("click", () => {
      ask = asks[b.dataset.ask];
      showError("");
      title.textContent = ask.title;
      body.textContent = ask.body;
      yes.textContent = ask.yes;
      actions.hidden = true;
      panel.hidden = false;
      yes.focus();
    }),
  );
  panel.querySelector("[data-confirm-no]").addEventListener("click", () => {
    close();
    actions.querySelector("[data-ask]")?.focus();
  });
  yes.addEventListener("click", async () => {
    if (!ask) return;
    const label = yes.textContent;
    yes.disabled = true;
    yes.textContent = ask.busy;
    try {
      await ask.run();
      close();
    } catch (err) {
      showError(err.message);
    } finally {
      yes.disabled = false;
      yes.textContent = label;
    }
  });
}

const confirmPanel =
  '<div class="ds-st-panel" data-confirm hidden><p class="ds-st-panel__title" data-confirm-title></p><p class="ds-sub ds-sub--body" data-confirm-body></p><div class="btn-row"><button type="button" class="btn btn--danger btn--sm" data-confirm-yes></button><button type="button" class="btn btn--secondary btn--sm" data-confirm-no>Cancel</button></div></div><p class="ds-st-error" data-row-error role="alert" hidden></p>';

function keyRow(row) {
  const name = row.querySelector("[data-row-name]").textContent;
  rowActions(row, {
    revoke: {
      title: `Revoke ${name}?`,
      body: "Anything using it stops working straight away.",
      yes: "Revoke it",
      busy: "Revoking…",
      run: async () => {
        await api("DELETE", `/api/v1/api-keys/${row.dataset.key}`);
        row.remove();
      },
    },
  });
}
document.querySelectorAll("[data-key]").forEach(keyRow);

/** The row the server draws for a key (settings.rs, keys), for one made just now. */
function newKeyRow(k) {
  const days = k.expires_at
    ? Math.round((new Date(k.expires_at) - Date.now()) / 86400000)
    : null;
  const expires =
    days === null
      ? "Never expires"
      : days <= 1
        ? "Expires tomorrow"
        : `Expires in ${days} days`;
  const li = document.createElement("li");
  li.className = "ds-st-device ds-st-device--plain";
  li.dataset.key = k.id;
  li.innerHTML = `<div class="ds-st-device__text"><span class="ds-st-device__name" data-row-name>${esc(k.name)}</span><span class="ds-sub"><span class="mono">${esc(k.token_preview)}</span> · Never used · ${expires}</span><span class="ds-st-scopes">${k.scopes.map((sc) => `<span class="ds-st-pill mono">${esc(sc)}</span>`).join("")}</span></div>
  <div class="ds-st-device__actions" data-row-actions><button type="button" class="btn btn--secondary btn--sm" data-ask="revoke">Revoke</button></div>${confirmPanel}`;
  keyRow(li);
  return li;
}

const keyForm = document.querySelector("[data-key-form]");
if (keyForm) {
  const status = keyForm.querySelector("[data-status]");
  const opener = document.querySelector("[data-key-new]");
  const openForm = (open) => {
    keyForm.hidden = !open;
    opener.setAttribute("aria-expanded", String(open));
    if (open) keyForm.elements.namedItem("name").focus();
    else {
      keyForm.reset();
      say(status, "");
    }
  };
  opener.addEventListener("click", () => openForm(keyForm.hidden));
  keyForm.querySelector("[data-key-cancel]").addEventListener("click", () => {
    openForm(false);
    opener.focus();
  });
  keyForm.addEventListener("submit", async (e) => {
    e.preventDefault();
    const name = keyForm.elements.namedItem("name").value.trim();
    const days = keyForm.elements.namedItem("expires_in_days").value;
    if (!name) {
      say(status, "Give the key a name.", "error");
      keyForm.elements.namedItem("name").focus();
      return;
    }
    const submit = keyForm.querySelector("[type=submit]");
    submit.disabled = true;
    say(status, "");
    try {
      const made = await api("POST", "/api/v1/api-keys", {
        name,
        expires_in_days: days ? Number(days) : null,
      });
      openForm(false);
      document.querySelector("[data-keys-empty]")?.remove();
      const row = newKeyRow(made.key);
      document.querySelector("[data-keys]").prepend(row);
      showOnce(row, "Your new key", [credField("Key", made.token)]);
    } catch (err) {
      say(status, err.message, "error");
    } finally {
      submit.disabled = false;
    }
  });
}

document.querySelectorAll("[data-grant]").forEach((row) => {
  const name = row.querySelector("[data-row-name]").textContent;
  rowActions(row, {
    disconnect: {
      title: `Disconnect ${name}?`,
      body: "It’s signed out and can’t read anything until you allow it again.",
      yes: "Disconnect",
      busy: "Disconnecting…",
      run: async () => {
        await api("DELETE", `/api/v1/oauth/grants/${row.dataset.grant}`);
        row.remove();
      },
    },
  });
});

/** An app's picture, or its initial (settings.rs, app_picture). */
const appPicture = (a) =>
  a.logo_url
    ? `<img src="${esc(a.logo_url)}" alt="" width="44" height="44">`
    : `<span>${esc((a.name.trim()[0] || "?").toUpperCase())}</span>`;
const PICTURE_TYPES = ["image/png", "image/jpeg", "image/webp"];

/** The redirect URIs typed one per line. */
const lines = (text) =>
  text
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean);

/** The app's own page (settings.rs, app_page): its picture, secret, details and deleting it. */
const appHead = document.querySelector(".ds-st-apphead[data-app]");
if (appHead) {
  const id = appHead.dataset.app;
  const nameEl = appHead.querySelector("[data-app-name]");
  const name = () => nameEl.textContent;

  // Picking a picture on the tile uploads it straight away.
  const pick = appHead.querySelector("[data-app-logo]");
  const error = appHead.querySelector("[data-logo-error]");
  const showError = (text) => {
    error.textContent = text;
    error.hidden = !text;
  };
  pick.addEventListener("change", async () => {
    const file = pick.files[0];
    pick.value = "";
    if (!file) return;
    if (!PICTURE_TYPES.includes(file.type))
      return showError("Use a PNG, JPEG or WebP picture.");
    if (file.size > 256 * 1024)
      return showError("Pictures are 256 KB at most.");
    showError("");
    const tile = pick.closest(".ds-st-logo");
    tile.classList.add("is-busy");
    try {
      const res = await fetch(`/api/v1/oauth/apps/${id}/logo`, {
        method: "PUT",
        headers: { "content-type": file.type },
        body: file,
        credentials: "same-origin",
      });
      const said = await res.json().catch(() => null);
      if (!res.ok)
        throw new Error(
          said?.error ||
            `The server said ${res.status}. Try again in a minute.`,
        );
      tile
        .querySelector(":scope > img, :scope > span:not(.ds-st-logo__badge)")
        ?.remove();
      pick.insertAdjacentHTML(
        "afterend",
        appPicture({ name: name(), logo_url: said.logo_url }),
      );
    } catch (err) {
      showError(err.message);
    } finally {
      tile.classList.remove("is-busy");
    }
  });

  const secretRow = document.querySelector("[data-secret]");
  if (secretRow) {
    rowActions(secretRow, {
      rotate: {
        title: "Make a new client secret?",
        body: "The old one stops working straight away.",
        yes: "Make a new secret",
        busy: "Making it…",
        run: async () => {
          const r = await api("POST", `/api/v1/oauth/apps/${id}/secret`);
          // After close() has shown the actions again.
          setTimeout(() =>
            showOnce(secretRow, "Your new client secret", [
              credField("Client secret", r.client_secret),
            ]),
          );
        },
      },
    });
  }

  const deleteRow = document.querySelector("[data-app-delete]");
  rowActions(deleteRow, {
    delete: {
      title: `Delete ${name()}?`,
      body: "This can’t be undone. Everyone signed in through it is signed out.",
      yes: "Delete it",
      busy: "Deleting…",
      run: async () => {
        await api("DELETE", `/api/v1/oauth/apps/${id}`);
        location.assign("/settings?tab=apps");
      },
    },
  });

  // Details: Save lights up once something changed.
  const form = document.querySelector("[data-app-edit]");
  const save = form.querySelector("[data-save]");
  const status = form.querySelector("[data-status]");
  const read = () => ({
    name: form.elements.namedItem("name").value.trim(),
    homepage_url: form.elements.namedItem("homepage_url").value.trim() || null,
    redirect_uris: lines(form.elements.namedItem("redirect_uris").value),
  });
  let initial = JSON.stringify(read());
  form.addEventListener("input", () => {
    save.disabled = JSON.stringify(read()) === initial;
    if (!save.disabled) say(status, "");
  });
  form.addEventListener("submit", async (e) => {
    e.preventDefault();
    const body = read();
    if (!body.name) {
      say(status, "Give the app a name.", "error");
      form.elements.namedItem("name").focus();
      return;
    }
    save.disabled = true;
    say(status, "Saving…");
    try {
      const app = await api("PATCH", `/api/v1/oauth/apps/${id}`, body);
      nameEl.textContent = app.name;
      form.elements.namedItem("redirect_uris").value =
        app.redirect_uris.join("\n");
      initial = JSON.stringify(read());
      say(status, "Saved.", "ok");
    } catch (err) {
      save.disabled = false;
      say(status, err.message, "error");
    }
  });
}

/** Making an app (settings.rs, new_app): once made, its id and secret take the form's place. */
const appForm = document.querySelector("[data-app-form]");
if (appForm) {
  const status = appForm.querySelector("[data-status]");
  appForm.addEventListener("submit", async (e) => {
    e.preventDefault();
    const f = appForm.elements;
    const body = {
      name: f.namedItem("name").value.trim(),
      homepage_url: f.namedItem("homepage_url").value.trim() || null,
      redirect_uris: lines(f.namedItem("redirect_uris").value),
    };
    if (!body.name) {
      say(status, "Give the app a name.", "error");
      f.namedItem("name").focus();
      return;
    }
    const submit = appForm.querySelector("[type=submit]");
    submit.disabled = true;
    say(status, "");
    try {
      const made = await api("POST", "/api/v1/oauth/apps", body);
      const a = made.app;
      const card = document.createElement("div");
      card.className = "ds-card ds-st-made";
      card.innerHTML = `<div class="ds-st-made__head"><span class="ds-st-logo">${appPicture(a)}</span><div><p class="ds-st-panel__title">${esc(a.name)} is ready</p><p class="ds-sub ds-sub--body">Copy the secret now: it won’t be shown again.</p></div></div>
        ${credField("Client id", a.client_id)}${made.client_secret ? credField("Client secret", made.client_secret) : ""}
        <div class="ds-st-foot"><a class="btn btn--primary" href="/settings?tab=apps&amp;app=${esc(a.id)}">Open ${esc(a.name)}</a></div>`;
      appForm.replaceWith(card);
      document.getElementById("st-new-t").textContent = a.name;
      card.querySelector("[data-copy]").focus();
    } catch (err) {
      say(status, err.message, "error");
      submit.disabled = false;
    }
  });
}
