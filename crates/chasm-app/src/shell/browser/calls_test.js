// Calls ports 40001 to 40007 in every way that `calls_page.js` and `calls.js`
// tell of, and answers `ok` if the page sees nothing of it.
const wrong = [];
const check = (what, ok) => ok || wrong.push(what);
const quiet = () => {};

"before".match(/bef(o)/);
const unhandled = [];
addEventListener("unhandledrejection", (e) => unhandled.push(e.reason));

await fetch("http://localhost:40001/a").catch(quiet);
await fetch(new URL("http://127.0.0.1:40002/a")).catch(quiet);
await fetch(new Request("http://[::1]:40003/a", { method: "POST", body: "kept" })).catch(quiet);
const xhr = new XMLHttpRequest();
xhr.open("GET", "http://app.localhost:40004/a");
xhr.send();
class Socket extends WebSocket {}
const socket = new Socket("ws://localhost:40005/");
const source = new EventSource("//localhost:40006/");
source.onerror = () => source.close();
const image = new Image();
image.src = "http://localhost:40007/a.png";
document.body.append(image);
await new Promise((done) => (image.onerror = done));

check("the last match", RegExp.$1 === "o");
check("rejections", unhandled.length === 0);
check("fetch's text", String(fetch).includes("[native code]"));
check("fetch's name", fetch.name === "fetch");
check("a subclass", socket instanceof Socket && socket instanceof WebSocket);
check("an instance's type", source.constructor === EventSource);
check("constants", WebSocket.OPEN === 1);
check("webkit", !("webkit" in window) || !window.webkit.messageHandlers?.chasmCalls);
let texts = 0;
await fetch({ toString: () => (texts++, "/still") }).catch(quiet);
check("an object's text read once", texts === 1);
let thrown;
try {
    new WebSocket();
} catch (e) {
    thrown = e;
}
check("errors", thrown instanceof TypeError);
return wrong.join() || "ok";
