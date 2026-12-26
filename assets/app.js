(function () {
  "use strict";

  /* ---------- 主题切换：跟随系统 → 深色 → 浅色 ---------- */
  var root = document.documentElement;
  var toggle = document.getElementById("theme-toggle");
  var order = [null, "dark", "light"];
  var labels = { null: "跟随系统", dark: "深色", light: "浅色" };

  function current() {
    return localStorage.getItem("docserver-theme") || null;
  }

  function apply(theme) {
    if (theme) {
      root.setAttribute("data-theme", theme);
    } else {
      root.removeAttribute("data-theme");
    }
    if (toggle) {
      toggle.title = "主题：" + labels[String(theme)];
      toggle.setAttribute("aria-label", "主题：" + labels[String(theme)]);
    }
  }

  apply(current());

  if (toggle) {
    toggle.addEventListener("click", function () {
      var idx = order.indexOf(current());
      var next = order[(idx + 1) % order.length];
      if (next) {
        localStorage.setItem("docserver-theme", next);
      } else {
        localStorage.removeItem("docserver-theme");
      }
      apply(next);
    });
  }

  /* ---------- 目录过滤 ---------- */
  var filter = document.getElementById("filter");
  if (filter) {
    filter.addEventListener("input", function () {
      var q = filter.value.trim().toLowerCase();
      var rows = document.querySelectorAll("table.listing tbody tr");
      var shown = 0;
      rows.forEach(function (row) {
        if (row.classList.contains("row-parent")) return;
        var name = row.getAttribute("data-name") || "";
        var hit = !q || name.indexOf(q) !== -1;
        row.style.display = hit ? "" : "none";
        if (hit) shown++;
      });
      var count = document.querySelector(".count");
      if (count) count.textContent = shown + " 项";
    });
  }

  /* ---------- 代码块复制按钮 ---------- */
  document.querySelectorAll(".markdown-body pre").forEach(function (pre) {
    var code = pre.querySelector("code");
    if (!code) return;
    var btn = document.createElement("button");
    btn.className = "icon-btn copy";
    btn.type = "button";
    btn.textContent = "复制";
    btn.addEventListener("click", function () {
      navigator.clipboard.writeText(code.innerText).then(function () {
        btn.textContent = "已复制";
        setTimeout(function () {
          btn.textContent = "复制";
        }, 1500);
      });
    });
    pre.appendChild(btn);
  });

  /* ---------- TOC 滚动高亮 ---------- */
  var tocLinks = document.querySelectorAll(".toc a");
  if (tocLinks.length && "IntersectionObserver" in window) {
    var byId = {};
    tocLinks.forEach(function (a) {
      byId[a.getAttribute("href").slice(1)] = a;
    });
    var visible = new Set();
    var observer = new IntersectionObserver(
      function (entries) {
        entries.forEach(function (entry) {
          if (entry.isIntersecting) visible.add(entry.target.id);
          else visible.delete(entry.target.id);
        });
        var first = null;
        document.querySelectorAll(".markdown-body h2, .markdown-body h3").forEach(function (h) {
          if (first === null && visible.has(h.id)) first = h.id;
        });
        tocLinks.forEach(function (a) {
          a.classList.toggle("active", a.getAttribute("href").slice(1) === first);
        });
      },
      { rootMargin: "-64px 0px -70% 0px", threshold: 0 }
    );
    document.querySelectorAll(".markdown-body h2, .markdown-body h3").forEach(function (h) {
      if (byId[h.id]) observer.observe(h);
    });
  }

  /* ---------- 上传 ---------- */
  var uploadBtn = document.getElementById("upload-btn");
  if (uploadBtn) {
    var mainEl = document.querySelector("main[data-upload-dir]");
    var uploadDir = mainEl ? mainEl.getAttribute("data-upload-dir") || "" : "";
    var uploadInput = document.getElementById("upload-input");
    var queueEl = document.getElementById("upload-queue");
    var overlay = document.getElementById("drop-overlay");
    var modal = document.getElementById("conflict-modal");
    var modalList = document.getElementById("conflict-list");
    var batchChain = Promise.resolve();
    var refreshPending = false;

    function uploadUrl(overwrite) {
      var u = "/__upload?dir=" + encodeURIComponent(uploadDir);
      if (overwrite) u += "&overwrite=1";
      return u;
    }

    function checkConflict(file) {
      return fetch(
        "/__upload/check?dir=" +
          encodeURIComponent(uploadDir) +
          "&name=" +
          encodeURIComponent(file.name)
      )
        .then(function (r) {
          return r.json();
        })
        .then(function (j) {
          return !!(j && j.exists);
        })
        .catch(function () {
          return false;
        });
    }

    function askConflict(names) {
      return new Promise(function (resolve) {
        modalList.innerHTML = "";
        names.forEach(function (n) {
          var li = document.createElement("li");
          li.textContent = n;
          modalList.appendChild(li);
        });
        modal.hidden = false;
        function onClick(e) {
          var action = e.target.getAttribute("data-conflict");
          if (!action) return;
          modal.hidden = true;
          modal.removeEventListener("click", onClick);
          resolve(action);
        }
        modal.addEventListener("click", onClick);
      });
    }

    function uploadOne(file, overwrite) {
      return new Promise(function (resolve) {
        var xhr = new XMLHttpRequest();
        xhr.open("POST", uploadUrl(overwrite));
        xhr.upload.onprogress = function (e) {
          if (e.lengthComputable) setItemProgress(itemByFile(file), e.loaded / e.total);
        };
        xhr.onload = function () {
          var j = null;
          try {
            j = JSON.parse(xhr.responseText);
          } catch (_) {}
          resolve({ status: xhr.status, body: j });
        };
        xhr.onerror = function () {
          resolve({ status: 0, body: null });
        };
        var fd = new FormData();
        fd.append("file", file, file.name);
        xhr.send(fd);
      });
    }

    var allItems = [];
    function itemByFile(file) {
      for (var i = 0; i < allItems.length; i++) {
        if (allItems[i].file === file) return allItems[i];
      }
      return null;
    }

    function addItem(file) {
      var el = document.createElement("div");
      el.className = "up-item uploading";
      el.innerHTML =
        '<div class="up-top"><span class="up-name"></span><span class="up-status">等待中…</span></div>' +
        '<div class="up-bar"><div class="up-fill"></div></div>';
      el.querySelector(".up-name").textContent = file.name;
      queueEl.appendChild(el);
      queueEl.hidden = false;
      var item = {
        file: file,
        el: el,
        fill: el.querySelector(".up-fill"),
        statusEl: el.querySelector(".up-status"),
      };
      allItems.push(item);
      return item;
    }

    function setItemProgress(item, ratio) {
      if (!item) return;
      var pct = Math.max(0, Math.min(1, ratio));
      item.fill.style.width = (pct * 100).toFixed(1) + "%";
    }

    function setItemStatus(item, text, cls) {
      if (!item) return;
      item.statusEl.textContent = text;
      item.el.classList.remove("uploading", "done", "error", "skipped");
      item.el.classList.add(cls);
    }

    function uploadItem(item, overwrite) {
      setItemStatus(item, "上传中…", "uploading");
      return uploadOne(item.file, overwrite).then(function (res) {
        if (res.status === 200 && res.body && res.body.ok) {
          setItemProgress(item, 1);
          setItemStatus(item, "已完成", "done");
          refreshPending = true;
          return;
        }
        if (res.status === 409) {
          setItemStatus(item, "同名文件已存在", "uploading");
          return askConflict([item.file.name]).then(function (action) {
            if (action === "overwrite") return uploadItem(item, true);
            if (action === "skip") {
              setItemStatus(item, "已跳过", "skipped");
              return;
            }
            setItemStatus(item, "已取消", "skipped");
          });
        }
        var msg =
          (res.body && res.body.error) ||
          (res.status === 413 ? "文件过大" : "上传失败");
        setItemStatus(item, msg, "error");
      });
    }

    function runBatch(files) {
      var items = files.map(addItem);
      return Promise.all(
        items.map(function (it) {
          return checkConflict(it.file);
        })
      )
        .then(function (flags) {
          var conflicts = items.filter(function (_, i) {
            return flags[i];
          });
          if (!conflicts.length) return { overwrite: false, skip: {} };
          return askConflict(
            conflicts.map(function (it) {
              return it.file.name;
            })
          ).then(function (action) {
            if (action === "cancel") {
              items.forEach(function (it) {
                if (conflicts.indexOf(it) !== -1) setItemStatus(it, "已取消", "skipped");
              });
              return null;
            }
            if (action === "overwrite") return { overwrite: true, skip: {} };
            var skip = {};
            conflicts.forEach(function (it) {
              skip[it.file.name] = true;
            });
            return { overwrite: false, skip: skip };
          });
        })
        .then(function (decision) {
          if (!decision) return;
          var chain = Promise.resolve();
          items.forEach(function (it) {
            chain = chain.then(function () {
              if (decision.skip[it.file.name]) {
                setItemStatus(it, "已跳过", "skipped");
                return;
              }
              return uploadItem(it, decision.overwrite);
            });
          });
          return chain;
        })
        .then(function () {
          if (refreshPending) {
            refreshPending = false;
            setTimeout(function () {
              location.reload();
            }, 800);
          }
        });
    }

    function enqueue(fileList) {
      var files = Array.prototype.slice.call(fileList || []);
      if (!files.length) return;
      batchChain = batchChain
        .catch(function () {})
        .then(function () {
          return runBatch(files);
        });
    }

    uploadBtn.addEventListener("click", function () {
      uploadInput.click();
    });
    uploadInput.addEventListener("change", function () {
      enqueue(uploadInput.files);
      uploadInput.value = "";
    });

    function hasFiles(e) {
      if (!e.dataTransfer) return false;
      var types = e.dataTransfer.types || [];
      for (var i = 0; i < types.length; i++) {
        if (types[i] === "Files") return true;
      }
      return false;
    }
    var dragDepth = 0;
    window.addEventListener("dragenter", function (e) {
      if (!hasFiles(e)) return;
      e.preventDefault();
      dragDepth++;
      overlay.hidden = false;
    });
    window.addEventListener("dragover", function (e) {
      if (!hasFiles(e)) return;
      e.preventDefault();
      e.dataTransfer.dropEffect = "copy";
    });
    window.addEventListener("dragleave", function (e) {
      if (!hasFiles(e)) return;
      dragDepth = Math.max(0, dragDepth - 1);
      if (dragDepth === 0) overlay.hidden = true;
    });
    window.addEventListener("drop", function (e) {
      if (!hasFiles(e)) return;
      e.preventDefault();
      dragDepth = 0;
      overlay.hidden = true;
      enqueue(e.dataTransfer.files);
    });
  }

  /* ---------- XLSX sheet 切换 ---------- */
  document.querySelectorAll(".xl-app").forEach(function (app) {
    var tabs = app.querySelectorAll(".xl-tab");
    var panels = app.querySelectorAll(".xl-panel");
    tabs.forEach(function (tab) {
      tab.addEventListener("click", function () {
        var idx = tab.getAttribute("data-sheet");
        tabs.forEach(function (t) {
          t.classList.toggle("active", t === tab);
        });
        panels.forEach(function (p) {
          p.classList.toggle("active", p.getAttribute("data-sheet") === idx);
        });
      });
    });
  });

})();