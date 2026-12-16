import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";
import QRCode from "qrcode";
import { Client, TalkMessage, loginWithAuthToken, loginWithQR } from "@evex-dev/linejs";
import { FileStorage } from "@evex-dev/linejs/storage";

const PORT = Number(process.env.PORT || 8788);
const HOST = process.env.HOST || "0.0.0.0";
const BRIDGE_TOKEN = (process.env.BRIDGE_TOKEN || "").trim();
const DATA_DIR = path.resolve(process.env.DATA_DIR || "./data");
const AUTH_FILE = path.join(DATA_DIR, "auth.json");
const STORAGE_FILE = path.join(DATA_DIR, "line-storage.json");

fs.mkdirSync(DATA_DIR, { recursive: true });

let activeClient = null;
let activeProfile = null;
let listenAbort = null;
let qrSessions = new Map();
let eventRing = [];
let unreadMap = new Map();
let profileCache = new Map();

function nowMs() {
  return Date.now();
}

function sendJson(res, status, obj) {
  const body = JSON.stringify(obj);
  res.writeHead(status, {
    "Content-Type": "application/json; charset=utf-8",
    "Content-Length": Buffer.byteLength(body),
  });
  res.end(body);
}

async function readJsonBody(req) {
  const chunks = [];
  let total = 0;
  for await (const ch of req) {
    total += ch.length;
    if (total > 25 * 1024 * 1024) throw new Error("Payload too large");
    chunks.push(ch);
  }
  const raw = Buffer.concat(chunks).toString("utf8").trim();
  return raw ? JSON.parse(raw) : {};
}

function checkAuth(req, res) {
  if (!BRIDGE_TOKEN) return true;
  const tok = String(req.headers["x-dpzalo-bridge-token"] || "").trim();
  if (tok !== BRIDGE_TOKEN) {
    sendJson(res, 401, { ok: false, error: "Invalid bridge token" });
    return false;
  }
  return true;
}

function saveAuth(authToken, profile) {
  fs.writeFileSync(
    AUTH_FILE,
    JSON.stringify({ authToken, profile, savedAt: nowMs() }, null, 2),
    "utf8",
  );
}

function loadSavedAuth() {
  try {
    if (!fs.existsSync(AUTH_FILE)) return null;
    const d = JSON.parse(fs.readFileSync(AUTH_FILE, "utf8"));
    return d && d.authToken ? d : null;
  } catch {
    return null;
  }
}

function clearSavedAuth() {
  for (const f of [AUTH_FILE, STORAGE_FILE]) {
    try {
      if (fs.existsSync(f)) fs.unlinkSync(f);
    } catch {}
  }
}

function avatarUrlFromPath(picturePath) {
  if (!picturePath) return "";
  if (picturePath.startsWith("http")) return picturePath;
  return `https://obs.line-scdn.net${picturePath.startsWith("/") ? "" : "/"}${picturePath}/preview`;
}

async function resolveNameAndAvatar(client, mid, isGroup) {
  const cached = profileCache.get(mid);
  if (cached && nowMs() - cached.at < 10 * 60 * 1000) return cached;
  let name = mid;
  let avatar = "";
  try {
    if (isGroup || mid.startsWith("c")) {
      const chat = await client.getChat(mid);
      const raw = chat?.raw || chat;
      name = raw?.chatName || raw?.name || mid;
      avatar = avatarUrlFromPath(raw?.picturePath || "");
    } else {
      const user = await client.getUser(mid);
      const raw = user?.raw || user;
      name = raw?.displayName || raw?.name || mid;
      avatar = avatarUrlFromPath(raw?.picturePath || "");
    }
  } catch {}
  const val = { name, avatar, at: nowMs() };
  profileCache.set(mid, val);
  return val;
}

function normalizeTalkMessage(rawMsg, myMid, fallbackChatId = "") {
  const raw = rawMsg?.raw || rawMsg || {};
  const id = String(raw.id || rawMsg?.id || `${nowMs()}_${Math.random()}`);
  const from = String(raw.from || rawMsg?.from?.id || "");
  const to = String(raw.to || rawMsg?.to?.id || fallbackChatId || "");
  const mine = Boolean(myMid && from === myMid);
  const chatId =
    fallbackChatId ||
    (to.startsWith("c") || to.startsWith("r") ? to : mine ? to : from);
  const ctype = String(raw.contentType || "NONE").toUpperCase();
  let msgType = "text";
  let text = String(raw.text || rawMsg?.text || "");
  if (ctype.includes("IMAGE") || ctype === "1") {
    msgType = "image";
    if (!text) text = "[Hình ảnh]";
  } else if (ctype.includes("VIDEO") || ctype === "2") {
    msgType = "video";
    if (!text) text = "[Video]";
  } else if (ctype.includes("AUDIO") || ctype === "3") {
    msgType = "voice";
    if (!text) text = "[Tin nhắn thoại]";
  } else if (ctype.includes("STICKER") || ctype === "7") {
    msgType = "sticker";
    if (!text) text = "[Sticker]";
  } else if (ctype.includes("FILE") || ctype === "14") {
    msgType = "file";
    const fname = raw.contentMetadata?.FILE_NAME || "Tệp đính kèm";
    if (!text) text = `[Tệp: ${fname}]`;
  }
  const ts = Number(raw.createdTime || raw.deliveredTime || nowMs());
  return {
    id,
    chat_id: chatId,
    sender_id: from,
    sender_name: "",
    mine,
    msg_type: msgType,
    text,
    media_url: "",
    ts,
  };
}

async function attachClient(client) {
  if (listenAbort) {
    try {
      listenAbort.abort();
    } catch {}
  }
  activeClient = client;
  const prof = await client.getMyProfile();
  const rawP = prof?.raw || prof || {};
  activeProfile = {
    mid: String(rawP.mid || ""),
    name: String(rawP.displayName || "LINE User"),
    avatar: avatarUrlFromPath(rawP.picturePath || ""),
  };
  if (client.authToken) {
    saveAuth(client.authToken, activeProfile);
  }
  listenAbort = new AbortController();
  const signal = listenAbort.signal;
  (async () => {
    try {
      for await (const ev of client.listen({ talk: true, square: false, signal })) {
        if (signal.aborted) break;
        const rawMsg = ev?.message || (ev?.type === "message" ? ev.data : null) || ev;
        if (!rawMsg) continue;
        const norm = normalizeTalkMessage(rawMsg, activeProfile?.mid || "");
        if (!norm.chat_id) continue;
        if (norm.sender_id) {
          const info = await resolveNameAndAvatar(client, norm.sender_id, false);
          norm.sender_name = info.name;
        }
        if (!norm.mine) {
          unreadMap.set(norm.chat_id, (unreadMap.get(norm.chat_id) || 0) + 1);
        }
        eventRing.push({ type: "message", ts: nowMs(), message: norm });
        if (eventRing.length > 200) eventRing.shift();
      }
    } catch (e) {
      if (!signal.aborted) {
        console.error("[line-bridge] listen loop stopped:", e?.message || e);
      }
    }
  })();
  return activeProfile;
}

async function tryRestoreOnBoot() {
  const saved = loadSavedAuth();
  if (!saved?.authToken) return;
  try {
    console.log("[line-bridge] Restoring saved LINE session...");
    const client = await loginWithAuthToken(saved.authToken, {
      device: "DESKTOPWIN",
      storage: new FileStorage(STORAGE_FILE),
    });
    const p = await attachClient(client);
    console.log("[line-bridge] Restored LINE session:", p.name, p.mid);
  } catch (e) {
    console.error("[line-bridge] Restore session failed:", e?.message || e);
  }
}

const server = http.createServer(async (req, res) => {
  try {
    if (!checkAuth(req, res)) return;
    const url = new URL(req.url || "/", `http://${req.headers.host || "localhost"}`);
    const pathname = url.pathname;

    if (req.method === "GET" && pathname === "/api/health") {
      return sendJson(res, 200, {
        ok: true,
        version: "1.0.0",
        backend: "linejs",
        logged_in: Boolean(activeClient && activeProfile),
        profile: activeProfile,
        message: activeProfile ? `Đã đăng nhập: ${activeProfile.name}` : "Chưa đăng nhập LINE",
      });
    }

    if (req.method === "POST" && pathname === "/api/qr/start") {
      const sessionId = crypto.randomUUID();
      const state = {
        session_id: sessionId,
        qr_url: "",
        qr_png_b64: "",
        pin: "",
        status: "starting",
        profile: null,
        error: "",
      };
      qrSessions.set(sessionId, state);

      let resolveQrReady;
      const qrReadyPromise = new Promise((resolve) => {
        resolveQrReady = resolve;
      });

      loginWithQR(
        {
          onReceiveQRUrl: async (qrUrl) => {
            state.qr_url = qrUrl;
            state.status = "waiting_scan";
            try {
              const dataUrl = await QRCode.toDataURL(qrUrl, { margin: 2, width: 260 });
              state.qr_png_b64 = dataUrl.replace(/^data:image\/png;base64,/, "");
            } catch {}
            resolveQrReady();
          },
          onPincodeRequest: (pin) => {
            state.pin = String(pin || "");
            state.status = "pin_required";
          },
        },
        {
          device: "DESKTOPWIN",
          storage: new FileStorage(STORAGE_FILE),
        },
      )
        .then(async (client) => {
          const prof = await attachClient(client);
          state.profile = prof;
          state.status = "logged_in";
        })
        .catch((err) => {
          state.status = "error";
          state.error = String(err?.message || err);
          resolveQrReady();
        });

      await Promise.race([
        qrReadyPromise,
        new Promise((r) => setTimeout(r, 12000)),
      ]);
      if (state.status === "error") {
        return sendJson(res, 500, { ok: false, error: state.error });
      }
      return sendJson(res, 200, {
        session_id: state.session_id,
        qr_url: state.qr_url,
        qr_png_b64: state.qr_png_b64,
        status: state.status,
      });
    }

    if (req.method === "GET" && pathname === "/api/qr/poll") {
      const sid = url.searchParams.get("session_id") || "";
      const st = qrSessions.get(sid);
      if (!st) {
        return sendJson(res, 200, { status: "expired", error: "Phiên QR đã hết hạn" });
      }
      return sendJson(res, 200, {
        status: st.status,
        pin: st.pin,
        profile: st.profile,
        error: st.error,
      });
    }

    if (req.method === "POST" && pathname === "/api/logout") {
      if (listenAbort) {
        try {
          listenAbort.abort();
        } catch {}
      }
      activeClient = null;
      activeProfile = null;
      unreadMap.clear();
      eventRing = [];
      clearSavedAuth();
      return sendJson(res, 200, { ok: true });
    }

    if (!activeClient) {
      return sendJson(res, 401, { ok: false, error: "Chưa đăng nhập LINE trên NUC Bridge" });
    }

    if (req.method === "GET" && pathname === "/api/conversations") {
      const boxRes = await activeClient.base.talk.getMessageBoxes({
        messageBoxListRequest: { messageBoxCountLimit: 50, lastMessagesPerMessageBoxCount: 1 },
      });
      const boxes = boxRes?.messageBoxes || [];
      const convs = [];
      for (const box of boxes) {
        const id = String(box.id || "");
        if (!id) continue;
        const isGroup = id.startsWith("c") || id.startsWith("r");
        const info = await resolveNameAndAvatar(activeClient, id, isGroup);
        const lastRaw = Array.isArray(box.lastMessages) ? box.lastMessages[0] : null;
        const lastNorm = lastRaw
          ? normalizeTalkMessage(lastRaw, activeProfile?.mid || "", id)
          : null;
        convs.push({
          id,
          name: info.name || id,
          avatar: info.avatar || "",
          is_group: isGroup,
          last_text: lastNorm?.text || "",
          last_ts: Number(lastNorm?.ts || box.lastModifiedTime || 0),
          unread: Number(unreadMap.get(id) || box.unreadCount || 0),
        });
      }
      convs.sort((a, b) => b.last_ts - a.last_ts);
      return sendJson(res, 200, { conversations: convs });
    }

    if (req.method === "GET" && pathname === "/api/messages") {
      const chatId = url.searchParams.get("chat_id") || "";
      const limit = Math.min(100, Math.max(10, Number(url.searchParams.get("limit") || 40)));
      if (!chatId) return sendJson(res, 400, { error: "Thiếu chat_id" });
      unreadMap.set(chatId, 0);
      const boxRes = await activeClient.base.talk.getMessageBoxes({
        messageBoxListRequest: { messageBoxCountLimit: 80, lastMessagesPerMessageBoxCount: 1 },
      });
      const box = (boxRes?.messageBoxes || []).find((b) => String(b.id) === chatId);
      if (!box || !box.lastDeliveredMessageId) {
        return sendJson(res, 200, { messages: [] });
      }
      const rawMsgs = await activeClient.base.talk.getPreviousMessagesV2WithRequest({
        request: {
          messageBoxId: chatId,
          endMessageId: box.lastDeliveredMessageId,
          messagesCount: limit,
        },
      });
      const out = [];
      for (const rm of rawMsgs || []) {
        let parsed = rm;
        try {
          parsed = await TalkMessage.fromRawTalk(rm, activeClient);
        } catch {}
        const norm = normalizeTalkMessage(parsed, activeProfile?.mid || "", chatId);
        if (norm.sender_id) {
          const info = await resolveNameAndAvatar(activeClient, norm.sender_id, false);
          norm.sender_name = info.name;
        }
        out.push(norm);
      }
      out.sort((a, b) => a.ts - b.ts);
      return sendJson(res, 200, { messages: out });
    }

    if (req.method === "POST" && pathname === "/api/messages/send") {
      const body = await readJsonBody(req);
      const chatId = String(body.chat_id || "").trim();
      const text = String(body.text || "").trim();
      if (!chatId || !text) return sendJson(res, 400, { error: "Thiếu chat_id hoặc text" });
      let sent;
      try {
        sent = await activeClient.base.talk.sendMessage({ to: chatId, text, e2ee: true });
      } catch {
        sent = await activeClient.base.talk.sendMessage({ to: chatId, text, e2ee: false });
      }
      const norm = normalizeTalkMessage(sent, activeProfile?.mid || "", chatId);
      norm.text = text;
      norm.mine = true;
      return sendJson(res, 200, { ok: true, message: norm });
    }

    if (req.method === "POST" && pathname === "/api/messages/send-image") {
      const body = await readJsonBody(req);
      const chatId = String(body.chat_id || "").trim();
      const b64 = String(body.data_b64 || "");
      const filename = String(body.filename || "image.jpg");
      if (!chatId || !b64) return sendJson(res, 400, { error: "Thiếu dữ liệu ảnh" });
      const buf = Buffer.from(b64, "base64");
      const blob = new Blob([buf], { type: "image/jpeg" });
      const sent = await activeClient.base.talk.sendMessage({
        to: chatId,
        contentType: "IMAGE",
        e2ee: false,
      });
      if (sent?.id && activeClient.base.obs?.uploadObjTalk) {
        await activeClient.base.obs.uploadObjTalk(sent.id, "image", blob, filename);
      }
      const norm = normalizeTalkMessage(sent, activeProfile?.mid || "", chatId);
      norm.msg_type = "image";
      norm.text = `[Hình ảnh: ${filename}]`;
      norm.mine = true;
      return sendJson(res, 200, { ok: true, message: norm });
    }

    if (req.method === "GET" && pathname === "/api/events") {
      const sinceTs = Number(url.searchParams.get("since_ts") || 0);
      const events = eventRing.filter((e) => e.ts > sinceTs);
      let unreadTotal = 0;
      for (const v of unreadMap.values()) unreadTotal += v;
      return sendJson(res, 200, {
        events,
        unread_total: unreadTotal,
        server_ts: nowMs(),
      });
    }

    sendJson(res, 404, { error: "Not found" });
  } catch (err) {
    console.error("[line-bridge] error:", err);
    sendJson(res, 500, { ok: false, error: String(err?.message || err) });
  }
});

server.listen(PORT, HOST, () => {
  console.log(`[line-bridge] DPZalo LINE Bridge listening on http://${HOST}:${PORT}`);
  tryRestoreOnBoot();
});
