// 活贴 · 前端入口 —— 按窗口类型分发:贴纸窄条 / 展开面板 / 快捷输入
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { PhysicalPosition } from "@tauri-apps/api/dpi";
import "./style.css";

interface Task {
  id: number;
  text: string;
  created_at: number;
}

const params = new URLSearchParams(window.location.search);
const windowKind = params.get("window") ?? "sticker";

if (windowKind === "quickinput") {
  mountQuickInput();
} else if (windowKind === "panel") {
  mountPanel();
} else {
  mountSticker();
}

function esc(s: string): string {
  return s.replace(/[&<>"']/g, (c) =>
    ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c] as string)
  );
}

/* ---------------- 快捷输入窗 ---------------- */

function mountQuickInput() {
  document.body.innerHTML = `
    <div class="qi-root">
      <div class="qi-frame">
        <div class="qi-label"><span class="qi-dot"></span>HUOTIE // QUICK CAPTURE</div>
        <input id="qi-input" class="qi-input" type="text"
               placeholder="要干什么活？写下来，忘不掉。" maxlength="200" autocomplete="off" />
        <div class="qi-hint"><kbd>Enter</kbd> 保存　<kbd>Esc</kbd> 取消</div>
      </div>
    </div>`;

  const input = document.getElementById("qi-input") as HTMLInputElement;

  // 顶部标签条作为拖拽把手,自由拖动整个输入窗
  const label = document.querySelector(".qi-label") as HTMLElement;
  let qiDrag: { startX: number; startY: number; winX: number; winY: number } | null = null;
  label.style.cursor = "move";
  label.addEventListener("mousedown", async (e) => {
    if (e.button !== 0) return;
    try {
      const pos = await getCurrentWindow().outerPosition();
      const scale = await getCurrentWindow().scaleFactor();
      qiDrag = { startX: e.screenX * scale, startY: e.screenY * scale, winX: pos.x, winY: pos.y };
      label.setPointerCapture(e.pointerId);
    } catch { /* ignore */ }
  });
  label.addEventListener("pointermove", async (e) => {
    if (!qiDrag) return;
    try {
      const scale = await getCurrentWindow().scaleFactor();
      const dx = e.screenX * scale - qiDrag.startX;
      const dy = e.screenY * scale - qiDrag.startY;
      await getCurrentWindow().setPosition(
        new PhysicalPosition(Math.round(qiDrag.winX + dx), Math.round(qiDrag.winY + dy))
      );
    } catch { /* ignore */ }
  });
  window.addEventListener("pointerup", () => { qiDrag = null; });

  function pinFocus() {
    input.focus();
    let n = 0;
    const timer = window.setInterval(() => {
      input.focus();
      if (++n >= 15 || document.activeElement === input && n >= 4) {
        window.clearInterval(timer);
      }
    }, 200);
  }
  listen("quickinput-opened", () => {
    input.value = "";
    setTimeout(pinFocus, 50);
  });

  window.addEventListener("keydown", async (e) => {
    if (e.key === "Escape") {
      input.value = "";
      await invoke("hide_quick_input");
    } else if (e.key === "Enter") {
      const text = input.value.trim();
      if (text) {
        await invoke("add_task", { text });
      }
      input.value = "";
      await invoke("hide_quick_input");
    }
  });

  setTimeout(pinFocus, 100);
}

/* ---------------- 贴纸窄条(恒 40px,永不 resize,零闪烁) ---------------- */

function mountSticker() {
  document.body.innerHTML = `
    <div class="st-strip" id="st-strip">
      <div class="st-strip-logo"><img class="st-logo-img" src="/logo.png" alt="" draggable="false" /></div>
      <div class="st-strip-items" id="st-strip-items"></div>
      <div class="st-strip-tail" id="st-strip-tail"></div>
    </div>`;

  let tasks: Task[] = [];

  function render() {
    const stripItems = document.getElementById("st-strip-items")!;
    const stripTail = document.getElementById("st-strip-tail")!;
    stripItems.innerHTML = tasks
      .slice(0, 5)
      .map((t, i) => `<div class="st-badge" title="${esc(t.text)}">${i + 1}</div>`)
      .join("");
    stripTail.textContent = tasks.length > 5 ? `+${tasks.length - 5}` : tasks.length === 0 ? "＋" : "";
  }

  // 悬停窄条 → 通知面板展开;离开窄条 → 启动收起倒计时
  // (若鼠标直接滑入面板,面板会取消这个倒计时)
  const strip = document.getElementById("st-strip")!;
  let dragging = false;
  strip.addEventListener("mouseenter", () => {
    if (!dragging) invoke("emit_expand", {}).catch(() => {});
  });
  strip.addEventListener("mouseleave", () => {
    invoke("emit_collapse_request", {}).catch(() => {});
  });

  /* ---- 纵向拖动:交给后端原生线程逐帧跟手(快、不卡),前端只管启动时机 ---- */
  let dragState: { startY: number; moved: boolean } | null = null;
  strip.addEventListener("mousedown", (e) => {
    if (e.button !== 0) return;
    dragState = { startY: e.screenY, moved: false };
  });
  strip.addEventListener("pointermove", (e) => {
    if (!dragState || dragState.moved) return;
    // 移动超过 4px 才算拖动(避免点按误触),一旦确认立刻把拖动全权交给后端原生循环
    if (Math.abs(e.screenY - dragState.startY) > 4) {
      dragState.moved = true;
      dragging = true;
      strip.classList.add("is-dragging");
      invoke("emit_collapse_request", {}).catch(() => {});
      invoke("strip_drag_start", {}).catch(() => {});
    }
  });
  window.addEventListener("pointerup", () => {
    if (!dragState) return;
    const wasDrag = dragState.moved;
    dragState = null;
    if (wasDrag) {
      // 后端循环检测到左键松开自行收尾(吸附+持久化),这里只清前端状态
      window.setTimeout(() => {
        dragging = false;
        strip.classList.remove("is-dragging");
      }, 120);
    }
  });
  // 启动拉一次,失败就 1 秒后重试;悬停展开时后端也会顺手推最新列表,不可能长期对不上
  const loadTasks = () => invoke<Task[]>("get_tasks").then((t) => { tasks = t; render(); }).catch(() => {
    window.setTimeout(loadTasks, 1000);
  });
  loadTasks();
  listen<Task[]>("tasks-changed", (ev) => { tasks = ev.payload; render(); });

  render();
}

/* ---------------- 展开面板(独立窗口,CSS 滑入滑出) ---------------- */

function mountPanel() {
  document.body.innerHTML = `
    <div class="st-panel" id="st-panel">
      <div class="st-panel-head">
        <div class="st-head-row">
          <div>
            <span class="st-panel-title">活贴<span class="st-panel-count" id="st-count"></span></span>
            <span class="st-panel-sub">HUOTIE // TASKS</span>
          </div>
          <button class="st-gear" id="st-gear" title="设置">&#9881;</button>
        </div>
      </div>
      <div class="st-list" id="st-list"></div>
      <div class="st-undo" id="st-undo">
        <span>已删除 1 条</span>
        <button class="st-undo-btn" id="st-undo-btn">撤销</button>
      </div>
      <div class="st-settings" id="st-settings">
        <div class="st-set-head">
          <button class="st-back" id="st-back">&lsaquo; 返回</button>
          <span>设置</span>
        </div>
        <div class="st-set-row">
          <div class="st-set-label">呼出快捷键</div>
          <button class="st-hotkey-btn" id="st-hotkey-btn" title="点击后按新组合键">Ctrl+B</button>
          <div class="st-set-hint">点击按钮，然后按下你想要的组合键</div>
        </div>
        <div class="st-set-row">
          <div class="st-set-label">开机自动启动</div>
          <button class="st-toggle" id="st-autostart" role="switch"></button>
        </div>
        <div class="st-set-row">
          <div class="st-set-label">小条上下位置 <span class="st-y-val" id="st-y-val">50</span></div>
          <input type="range" class="st-y-slider" id="st-y-slider" min="0" max="100" step="1" value="50" />
          <div class="st-set-hint">0 = 最上方,100 = 最下方;拖动后小条和面板一起跟过去,也能直接拖小条</div>
        </div>
        <div class="st-toast" id="st-toast"></div>
      </div>
      <div class="st-panel-foot">
        <kbd id="st-foot-hotkey">Ctrl+B</kbd> 记新活
      </div>
    </div>`;

  const panel = document.getElementById("st-panel")!;
  let tasks: Task[] = [];
  let undoTimer: number | null = null;
  let collapseTimer: number | null = null;

  function render() {
    const list = document.getElementById("st-list")!;
    const count = document.getElementById("st-count")!;
    count.textContent = tasks.length ? `${tasks.length}` : "";

    if (tasks.length === 0) {
      list.innerHTML = `<div class="st-empty">
        <div class="st-empty-mark">✓</div>
        <div>暂无任务</div>
        <div class="st-empty-sub">按 <kbd>Ctrl+\`</kbd> 随手记一条</div>
      </div>`;
    } else {
      list.innerHTML = tasks
        .map(
          (t, i) => `
        <div class="st-item" data-id="${t.id}">
          <span class="st-item-no">${String(i + 1).padStart(2, "0")}</span>
          <span class="st-item-text">${esc(t.text)}</span>
          <button class="st-item-del" data-del="${t.id}" title="完成,删掉">×</button>
        </div>`
        )
        .join("");
    }
  }

  function expand() {
    if (collapseTimer) { window.clearTimeout(collapseTimer); collapseTimer = null; }
    // 面板窗口显示 + CSS 滑入
    invoke("set_expanded", { expanded: true }).then(() => {
      requestAnimationFrame(() => panel.classList.add("is-in"));
    }).catch(() => {});
  }

  function collapse() {
    panel.classList.remove("is-in");
    window.setTimeout(() => {
      invoke("set_expanded", { expanded: false }).catch(() => {});
    }, 260);
  }

  // 窄条悬停/离开通过后端广播来驱动
  listen("panel-expand", () => expand());
  listen("panel-collapse", () => {
    // 鼠标离开窄条 → 给 300ms 宽限,若鼠标进了面板就取消收起
    if (collapseTimer) window.clearTimeout(collapseTimer);
    collapseTimer = window.setTimeout(() => collapse(), 300);
  });

  // 鼠标在面板内 → 永不收起;离开面板 → 收起
  panel.addEventListener("mouseenter", () => {
    if (collapseTimer) { window.clearTimeout(collapseTimer); collapseTimer = null; }
  });
  panel.addEventListener("mouseleave", () => {
    if (collapseTimer) window.clearTimeout(collapseTimer);
    collapseTimer = window.setTimeout(() => collapse(), 200);
  });

  // 删除 + 5 秒撤销
  document.addEventListener("click", async (e) => {
    const btn = (e.target as HTMLElement).closest("[data-del]") as HTMLElement | null;
    if (btn) {
      const id = Number(btn.dataset.del);
      tasks = (await invoke("delete_task", { id })) as Task[];
      render();
      showUndo();
      return;
    }
    if ((e.target as HTMLElement).closest("#st-undo-btn")) {
      tasks = (await invoke("undo_delete")) as Task[];
      render();
      hideUndo();
    }
  });

  function showUndo() {
    const el = document.getElementById("st-undo")!;
    el.classList.add("is-show");
    if (undoTimer) window.clearTimeout(undoTimer);
    undoTimer = window.setTimeout(hideUndo, 5000);
  }
  function hideUndo() {
    document.getElementById("st-undo")!.classList.remove("is-show");
    if (undoTimer) { window.clearTimeout(undoTimer); undoTimer = null; }
  }

  /* ---- 设置 ---- */

  interface Settings { hotkey: string; autostart: boolean; strip_y_percent: number | null }
  let settings: Settings = { hotkey: "ctrl+b", autostart: true, strip_y_percent: 50 };

  const gearBtn = document.getElementById("st-gear")!;
  const settingsView = document.getElementById("st-settings")!;
  const backBtn = document.getElementById("st-back")!;
  const hotkeyBtn = document.getElementById("st-hotkey-btn") as HTMLButtonElement;
  const autostartBtn = document.getElementById("st-autostart")!;
  const ySlider = document.getElementById("st-y-slider") as HTMLInputElement;
  const yVal = document.getElementById("st-y-val")!;
  let ySliding = false;
  let yTimer: number | null = null;
  const toast = document.getElementById("st-toast")!;
  const footHotkey = document.getElementById("st-foot-hotkey")!;

  function displayHotkey(raw: string): string {
    return raw.split("+").map((part) => {
      const p = part.trim().toLowerCase();
      if (p === "ctrl" || p === "control") return "Ctrl";
      if (p === "shift") return "Shift";
      if (p === "alt") return "Alt";
      if (p === "super" || p === "meta" || p === "cmd") return "Win";
      if (p === "backquote") return "`";
      if (p.length === 1) return p.toUpperCase();
      return p[0].toUpperCase() + p.slice(1);
    }).join("+");
  }

  function renderSettings() {
    const disp = displayHotkey(settings.hotkey);
    hotkeyBtn.textContent = disp;
    footHotkey.textContent = disp;
    autostartBtn.classList.toggle("is-on", settings.autostart);
    const pct = Math.round(settings.strip_y_percent ?? 50);
    yVal.textContent = `${pct}`;
    if (!ySliding) ySlider.value = `${pct}`;
  }

  function showToast(msg: string, bad = false) {
    toast.textContent = msg;
    toast.classList.toggle("is-bad", bad);
    toast.classList.add("is-show");
    window.setTimeout(() => toast.classList.remove("is-show"), 2600);
  }

  gearBtn.addEventListener("click", () => settingsView.classList.add("is-open"));
  backBtn.addEventListener("click", () => settingsView.classList.remove("is-open"));

  // 快捷键录制:点击进入录制态,下一次组合键按下即保存
  let recording = false;
  hotkeyBtn.addEventListener("click", () => {
    recording = true;
    hotkeyBtn.classList.add("is-recording");
    hotkeyBtn.textContent = "按下组合键…";
  });

  window.addEventListener("keydown", async (e) => {
    if (!recording) return;
    e.preventDefault();
    e.stopPropagation();
    const key = e.key;
    if (["Control", "Shift", "Alt", "Meta"].includes(key)) return;
    const mods: string[] = [];
    if (e.ctrlKey) mods.push("ctrl");
    if (e.altKey) mods.push("alt");
    if (e.shiftKey) mods.push("shift");
    if (mods.length === 0) {
      showToast("组合键需要包含 Ctrl / Alt / Shift 之一", true);
      recording = false;
      hotkeyBtn.classList.remove("is-recording");
      renderSettings();
      return;
    }
    let keyName = key.toLowerCase();
    const keyMap: Record<string, string> = {
      " ": "space", "`": "backquote",
      "arrowup": "up", "arrowdown": "down",
      "arrowleft": "left", "arrowright": "right",
    };
    keyName = keyMap[keyName] ?? keyName;
    if (keyName === "escape") {
      recording = false;
      hotkeyBtn.classList.remove("is-recording");
      renderSettings();
      return;
    }
    const combo = [...mods, keyName].join("+");
    recording = false;
    hotkeyBtn.classList.remove("is-recording");
    try {
      settings = await invoke("set_hotkey", { hotkey: combo }) as Settings;
      renderSettings();
      showToast("快捷键已改为 " + displayHotkey(settings.hotkey));
    } catch (err) {
      renderSettings();
      showToast(String(err), true);
    }
  }, true);

  // 小条上下位置:滑杆拖动即时生效(防抖),面板跟随一起走
  ySlider.addEventListener("pointerdown", () => { ySliding = true; });
  window.addEventListener("pointerup", () => { ySliding = false; });
  ySlider.addEventListener("input", () => {
    const v = Number(ySlider.value);
    yVal.textContent = `${v}`;
    if (yTimer) window.clearTimeout(yTimer);
    yTimer = window.setTimeout(async () => {
      try {
        settings = await invoke("set_strip_y_percent", { percent: v }) as Settings;
        renderSettings();
      } catch (err) {
        showToast(String(err), true);
      }
    }, 80);
  });

  autostartBtn.addEventListener("click", async () => {
    try {
      settings = await invoke("set_autostart", { enabled: !settings.autostart }) as Settings;
      renderSettings();
      showToast(settings.autostart ? "已开启开机自启" : "已关闭开机自启");
    } catch (err) {
      showToast(String(err), true);
    }
  });

  invoke<Settings>("get_settings").then((st) => { settings = st; renderSettings(); });
  listen<Settings>("settings-changed", (ev) => { settings = ev.payload; renderSettings(); });

  // 启动拉一次,失败就 1 秒后重试;悬停展开时后端也会顺手推最新列表,不可能长期对不上
  const loadTasks = () => invoke<Task[]>("get_tasks").then((t) => { tasks = t; render(); }).catch(() => {
    window.setTimeout(loadTasks, 1000);
  });
  loadTasks();
  listen<Task[]>("tasks-changed", (ev) => { tasks = ev.payload; render(); });

  render();
}
