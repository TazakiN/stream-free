using System.Runtime.InteropServices;
using System.Text.Json;
using Microsoft.Web.WebView2.Core;
using Microsoft.Web.WebView2.WinForms;

internal static class Program
{
    [STAThread]
    private static void Main(string[] args)
    {
        ApplicationConfiguration.Initialize();
        var action = args.Length > 0 && !string.IsNullOrWhiteSpace(args[0]) ? args[0] : "play";
        var siteKey = args.Length > 1 && !string.IsNullOrWhiteSpace(args[1]) ? args[1] : "";
        Application.Run(new VerificationForm(action, siteKey));
    }
}

internal sealed class VerificationForm : Form
{
    private const string Origin = "https://z4.idlixku.com";
    private const string DefaultSiteKey = "0x4AAAAAAB4OxS-c9fV6wteq";
    private const int GwlExStyle = -20;
    private const nint WsExTransparent = 0x20;
    private const nint WsExToolWindow = 0x80;
    private const nint WsExAppWindow = 0x40000;
    private const int SwHide = 0;
    private const int SwShow = 5;
    private const uint SwpNoSize = 0x0001;
    private const uint SwpNoMove = 0x0002;
    private const uint SwpNoZOrder = 0x0004;
    private const uint SwpFrameChanged = 0x0020;

    private readonly string action;
    private readonly string siteKey;
    private readonly WebView2 webView = new() { Dock = DockStyle.Fill };
    private readonly System.Windows.Forms.Timer revealTimer = new() { Interval = 6_000 };
    private readonly System.Windows.Forms.Timer timeout = new() { Interval = 55_000 };
    private bool revealed;
    private bool finished;

    [DllImport("user32.dll", EntryPoint = "GetWindowLongPtrW")]
    private static extern nint GetWindowLongPtr(nint hWnd, int nIndex);

    [DllImport("user32.dll", EntryPoint = "SetWindowLongPtrW")]
    private static extern nint SetWindowLongPtr(nint hWnd, int nIndex, nint dwNewLong);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool SetWindowPos(
        nint hWnd, nint hWndInsertAfter, int x, int y, int cx, int cy, uint uFlags);

    [DllImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool ShowWindow(nint hWnd, int nCmdShow);

    protected override bool ShowWithoutActivation => !revealed;

    protected override CreateParams CreateParams
    {
        get
        {
            var cp = base.CreateParams;
            if (!revealed)
                cp.ExStyle |= (int)WsExTransparent;
            return cp;
        }
    }

    public VerificationForm(string action, string siteKey)
    {
        this.action = string.IsNullOrWhiteSpace(action) ? "play" : action.Trim();
        this.siteKey = string.IsNullOrWhiteSpace(siteKey) ? DefaultSiteKey : siteKey.Trim();
        Text = "IDLIX — Verification";
        FormBorderStyle = FormBorderStyle.FixedDialog;
        Size = new Size(420, 260);
        MaximizeBox = false;
        MinimizeBox = false;
        StartPosition = FormStartPosition.CenterScreen;
        WindowState = FormWindowState.Normal;
        Opacity = 0;
        ShowInTaskbar = false;
        BackColor = Color.FromArgb(20, 20, 20);
        Controls.Add(webView);

        revealTimer.Tick += (_, _) => Reveal();
        timeout.Tick += (_, _) => Finish(false, reason: "timed out");
        Shown += async (_, _) => await StartAsync();
        FormClosing += (_, _) =>
        {
            revealTimer.Stop();
            timeout.Stop();
            if (!finished)
            {
                Environment.ExitCode = 1;
                Console.Error.WriteLine("Turnstile verification failed: closed by user");
            }
        };
    }

    private void Reveal()
    {
        revealTimer.Stop();
        if (finished || revealed || IsDisposed) return;
        revealed = true;
        if (IsHandleCreated)
        {
            // Toggle extended styles in place instead of setting ShowInTaskbar = true,
            // which calls RecreateHandle() in WinForms and tears down the hosted WebView2 HWND.
            var exStyle = GetWindowLongPtr(Handle, GwlExStyle);
            exStyle &= ~(WsExTransparent | WsExToolWindow);
            exStyle |= WsExAppWindow;
            ShowWindow(Handle, SwHide);
            SetWindowLongPtr(Handle, GwlExStyle, exStyle);
            SetWindowPos(
                Handle,
                nint.Zero,
                0,
                0,
                0,
                0,
                SwpNoMove | SwpNoSize | SwpNoZOrder | SwpFrameChanged);
            CenterToScreen();
            Opacity = 1.0;
            TopMost = true;
            ShowWindow(Handle, SwShow);
        }
        else
        {
            CenterToScreen();
            Opacity = 1.0;
            TopMost = true;
        }
        BringToFront();
        Activate();
    }

    private async Task StartAsync()
    {
        try
        {
            var dataDir = Path.Combine(Path.GetTempPath(), "idlix-turnstile-wv2");
            Directory.CreateDirectory(dataDir);
            var environment = await CoreWebView2Environment.CreateAsync(userDataFolder: dataDir);
            await webView.EnsureCoreWebView2Async(environment);
            webView.CoreWebView2.Settings.AreDefaultContextMenusEnabled = false;
            webView.CoreWebView2.Settings.AreDevToolsEnabled = false;
            webView.CoreWebView2.AddWebResourceRequestedFilter(
                Origin + "/__idlix_verify", CoreWebView2WebResourceContext.Document);
            webView.CoreWebView2.WebResourceRequested += (_, e) =>
            {
                var html = BuildHtml(action, siteKey);
                var bytes = System.Text.Encoding.UTF8.GetBytes(html);
                var stream = new MemoryStream(bytes);
                e.Response = webView.CoreWebView2.Environment.CreateWebResourceResponse(
                    stream, 200, "OK", "Content-Type: text/html; charset=utf-8");
            };
            webView.CoreWebView2.DocumentTitleChanged += (_, _) =>
            {
                var title = webView.CoreWebView2.DocumentTitle;
                if (title.StartsWith("TOKEN|", StringComparison.Ordinal) && title.Length > 6)
                    Finish(true, title[6..]);
            };
            webView.CoreWebView2.NavigationCompleted += (_, e) =>
            {
                if (!e.IsSuccess)
                    Finish(false, reason: "navigation failed");
            };
            webView.CoreWebView2.ProcessFailed += (_, e) =>
            {
                void Fail()
                {
                    if (!IsDisposed) Finish(false, reason: $"WebView2 process failed ({e.ProcessFailedKind})");
                }
                try
                {
                    if (IsHandleCreated) BeginInvoke(new Action(Fail));
                    else Fail();
                }
                catch
                {
                    // Form is already shutting down.
                }
            };
            timeout.Start();
            revealTimer.Start();
            webView.CoreWebView2.Navigate(Origin + "/__idlix_verify");
        }
        catch
        {
            Finish(false, reason: "failed to start WebView2");
        }
    }

    private static string BuildHtml(string action, string siteKey)
    {
        var actionJson = JsonSerializer.Serialize(action);
        var siteKeyJson = JsonSerializer.Serialize(siteKey);
        var html = """
<!doctype html><html><head><meta charset="utf-8"><style>
html,body{margin:0;height:100%;background:#141414;color:#f5f5f7;font-family:sans-serif;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:14px;padding:12px;box-sizing:border-box}
.lbl{font-size:13px;color:#d0d0d5;text-align:center}
.err{font-size:12px;color:#ff6b6b;min-height:16px;text-align:center}
.retry{display:none;background:#d50032;color:#fff;border:none;border-radius:6px;padding:7px 16px;font-size:12.5px;font-weight:700;cursor:pointer}
.retry:hover{background:#ff1744}
</style></head><body>
<div class="lbl">Complete verification to start playback</div>
<div id="check"></div>
<div id="err" class="err"></div>
<button id="retry" class="retry" onclick="retryWidget()">Retry verification</button>
<script>
window.__token=null;
window.__status='LOADING';
window.__widgetId=null;
function showLoadErr(){
  window.__status='LOAD_ERR';
  document.getElementById('err').textContent='Could not load verification script. Check your network.';
  document.getElementById('retry').style.display='inline-block';
}
function renderWidget(){
  window.__token=null;
  window.__status='READY';
  document.getElementById('err').textContent='';
  document.getElementById('retry').style.display='none';
  if(typeof turnstile==='undefined'){showLoadErr();return;}
  if(window.__widgetId!==null){try{turnstile.remove(window.__widgetId);}catch(e){}window.__widgetId=null;}
  window.__widgetId=turnstile.render('#check',{
    sitekey:__SITE_KEY__,
    action:__ACTION__,
    theme:'dark',
    callback:function(t){window.__token=t;window.__status='TOKEN';document.title='TOKEN|'+t;},
    'expired-callback':function(){
      window.__token=null;
      window.__status='EXPIRED';
      document.getElementById('err').textContent='Verification expired. Please try again.';
      document.getElementById('retry').style.display='inline-block';
    },
    'error-callback':function(c){
      window.__status='ERR:'+c;
      document.getElementById('err').textContent='Verification error ('+c+'). Click Retry to try again.';
      document.getElementById('retry').style.display='inline-block';
      return true;
    }
  });
}
function retryWidget(){
  if(typeof turnstile==='undefined'){location.reload();return;}
  renderWidget();
}
function onloadCb(){renderWidget();}
</script>
<script src="https://challenges.cloudflare.com/turnstile/v0/api.js?render=explicit&onload=onloadCb" onerror="showLoadErr()"></script>
</body></html>
""";
        return html.Replace("__SITE_KEY__", siteKeyJson, StringComparison.Ordinal)
            .Replace("__ACTION__", actionJson, StringComparison.Ordinal);
    }

    private void Finish(bool success, string token = "", string reason = "")
    {
        if (finished) return;
        finished = true;
        revealTimer.Stop();
        timeout.Stop();
        if (success && !string.IsNullOrEmpty(token))
        {
            Console.Out.WriteLine(token);
            Environment.ExitCode = 0;
        }
        else
        {
            if (!string.IsNullOrEmpty(reason))
                Console.Error.WriteLine("Turnstile verification failed: " + reason);
            Environment.ExitCode = 1;
        }
        Close();
    }
}
