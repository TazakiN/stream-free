"""Visible Cloudflare Turnstile verification dialog using WebKitGTK.

Run as a script: python3 -m idlix_linux.turnstile <action> [site_key]
Prints the verification token to stdout, or exits non-zero with a short
diagnostic message on stderr.

The app calls this as a subprocess so the nested Gtk.main() loop never
runs inside a worker thread.
"""

import os
import subprocess
import sys

DEFAULT_SITE_KEY = "0x4AAAAAAB4OxS-c9fV6wteq"
WEB_ORIGIN = "https://z4.idlixku.com/"

PAGE = """<!doctype html><html><head><style>
html,body{margin:0;height:100%;background:#141414;color:#f5f5f7;
font-family:sans-serif;display:flex;flex-direction:column;align-items:center;
justify-content:center;gap:14px;padding:12px;box-sizing:border-box;}
.lbl{font-size:13px;color:#d0d0d5;text-align:center;}
.err{font-size:12px;color:#ff6b6b;min-height:16px;text-align:center;}
.retry{display:none;background:#d50032;color:#fff;border:none;border-radius:6px;
padding:7px 16px;font-size:12.5px;font-weight:700;cursor:pointer;}
.retry:hover{background:#ff1744;}
</style></head><body>
<div class="lbl">Complete verification to start playback</div>
<div id="check"></div>
<div id="err" class="err"></div>
<button id="retry" class="retry" onclick="retryWidget()">Retry verification</button>
<script src="https://challenges.cloudflare.com/turnstile/v0/api.js?render=explicit&onload=onloadCb"
        onerror="showLoadErr()"></script>
<script>
window.__token = null;
window.__status = 'LOADING';
window.__widgetId = null;
function showLoadErr() {
  window.__status = 'LOAD_ERR';
  document.getElementById('err').textContent = 'Could not load verification script. Check your network.';
  document.getElementById('retry').style.display = 'inline-block';
}
function renderWidget() {
  window.__token = null;
  window.__status = 'READY';
  document.getElementById('err').textContent = '';
  document.getElementById('retry').style.display = 'none';
  if (typeof turnstile === 'undefined') { showLoadErr(); return; }
  if (window.__widgetId !== null) {
    try { turnstile.remove(window.__widgetId); } catch (e) {}
    window.__widgetId = null;
  }
  window.__widgetId = turnstile.render('#check', {
    sitekey: '__SITE_KEY__',
    action: '__ACTION__',
    theme: 'dark',
    callback: function (t) {
      window.__token = t;
      window.__status = 'TOKEN';
      document.title = 'TOKEN';
    },
    'expired-callback': function () {
      window.__token = null;
      window.__status = 'EXPIRED';
      document.getElementById('err').textContent = 'Verification expired. Please try again.';
      document.getElementById('retry').style.display = 'inline-block';
    },
    'error-callback': function (c) {
      window.__status = 'ERR:' + c;
      document.getElementById('err').textContent = 'Verification error (' + c + '). Click Retry to try again.';
      document.getElementById('retry').style.display = 'inline-block';
      return true;
    }
  });
}
function retryWidget() {
  if (typeof turnstile === 'undefined') {
    location.reload();
    return;
  }
  renderWidget();
}
function onloadCb() { renderWidget(); }
</script></body></html>"""


def mint(action="play", site_key=None, timeout_ms=55000):
    import gi

    gi.require_version("Gtk", "3.0")
    gi.require_version("Gdk", "3.0")
    gi.require_version("WebKit2", "4.1")
    from gi.repository import Gdk, GLib, Gtk, WebKit2

    result = {"token": None, "reason": "cancelled"}
    key = (site_key or "").strip() or DEFAULT_SITE_KEY
    act = (action or "").strip() or "play"

    GLib.set_prgname("idlix")
    GLib.set_application_name("IDLIX")

    win = Gtk.Window(title="IDLIX — Verification")
    try:
        win.set_wmclass("idlix", "idlix")
    except Exception:
        pass
    win.set_type_hint(Gdk.WindowTypeHint.DIALOG)
    win.set_keep_above(True)
    win.set_default_size(420, 260)
    win.set_position(Gtk.WindowPosition.CENTER)
    win.set_resizable(False)
    icon_path = os.path.join(
        os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
        "assets",
        "idlix.png",
    )
    if os.path.exists(icon_path):
        try:
            Gtk.Window.set_default_icon_from_file(icon_path)
            win.set_icon_from_file(icon_path)
        except Exception:
            pass

    def on_delete(*_args):
        result["reason"] = "closed by user"
        Gtk.main_quit()
        return False

    win.connect("delete-event", on_delete)
    view = WebKit2.WebView()

    def on_terminated(_v, reason):
        result["reason"] = f"WebKit process terminated ({reason})"
        Gtk.main_quit()

    view.connect("web-process-terminated", on_terminated)
    win.add(view)
    win.show_all()
    try:
        win.present()
    except Exception:
        pass

    html = (
        PAGE.replace("__SITE_KEY__", key)
        .replace("__ACTION__", act)
    )
    view.load_html(html, WEB_ORIGIN)

    def poll():
        view.run_javascript(
            "(window.__status || '') + '|' + (window.__token || '')",
            None,
            on_js,
            None,
        )
        return True

    def on_js(v, res, _data):
        try:
            value = v.run_javascript_finish(res).get_js_value().to_string()
        except Exception:
            return
        if not value or "|" not in value:
            return
        status, tok = value.split("|", 1)
        if status == "TOKEN" and tok:
            result["token"] = tok
            result["reason"] = ""
            Gtk.main_quit()
        elif status.startswith("ERR:") or status in ("LOAD_ERR", "EXPIRED"):
            result["reason"] = status

    def on_timeout():
        if not result["token"]:
            if result["reason"] == "cancelled":
                result["reason"] = "timed out"
            Gtk.main_quit()
        return False

    GLib.timeout_add(350, poll)
    GLib.timeout_add(timeout_ms, on_timeout)
    Gtk.main()
    return result["token"], result["reason"]


def mint_subprocess(action="play", site_key=None, timeout=65):
    """Run the WebKitGTK minter in its own process and return the token."""
    app_dir = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    env = os.environ.copy()
    existing_pp = env.get("PYTHONPATH", "")
    env["PYTHONPATH"] = f"{app_dir}:{existing_pp}" if existing_pp else app_dir
    cmd = [sys.executable, "-m", "idlix_linux.turnstile", str(action or "play")]
    if site_key:
        cmd.append(str(site_key))
    proc = subprocess.run(
        cmd,
        capture_output=True,
        text=True,
        timeout=timeout,
        env=env,
    )
    token = proc.stdout.strip()
    return token or None


if __name__ == "__main__":
    action = sys.argv[1] if len(sys.argv) > 1 else "play"
    site_key = sys.argv[2] if len(sys.argv) > 2 else None
    token, reason = mint(action, site_key=site_key)
    if not token:
        if reason:
            sys.stderr.write(f"Turnstile verification failed: {reason}\n")
        sys.exit(1)
    sys.stdout.write(token)
