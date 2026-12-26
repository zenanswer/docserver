(function () {
  "use strict";

  var host = document.getElementById("pptx-viewer");
  if (!host || !window.PPTXjs) return;

  var src = host.getAttribute("data-src");
  var loading = document.getElementById("pptx-loading");
  var errorBox = document.getElementById("pptx-error");
  var errorMsg = document.getElementById("pptx-error-msg");

  var failed = false;
  function showError(message) {
    if (failed) return;
    failed = true;
    if (loading) loading.hidden = true;
    if (errorMsg && message) errorMsg.textContent = message;
    if (errorBox) errorBox.hidden = false;
  }

  try {
    var viewer = new window.PPTXjs.PptxViewer(host, {
      mode: "slideshow",
      scale: "contain",
      keyboard: "global",
      slideshow: {
        nav: true,
        showSlideNumber: true,
        transition: "none"
      }
    });
    viewer.on("load", function () {
      if (loading) loading.hidden = true;
    });
    viewer.on("error", function () {
      showError("无法解析这个演示文稿（可能已加密或文件损坏）");
    });
    Promise.resolve(viewer.load(src)).catch(function (e) {
      showError(
        e && e.message
          ? "加载演示文稿失败：" + e.message
          : "加载演示文稿失败"
      );
    });
  } catch (e) {
    showError((e && e.message) || "初始化预览失败");
  }
})();
