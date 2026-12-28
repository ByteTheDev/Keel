(function () {
  "use strict";

  // ---------------------------------------------------------------------------
  // Syntax highlighting for the demo editor.
  // Rules use only non-capturing groups, so match indexes map to rule order.
  // ---------------------------------------------------------------------------
  var RULES = {
    html: [
      ["tk-com", /<!--[\s\S]*?-->/],
      ["tk-meta", /<!doctype[^>]*>/i],
      ["tk-str", /"[^"]*"/],
      ["tk-tag", /<\/?[a-zA-Z][\w-]*|\/?>/],
      ["tk-attr", /[\w-]+(?==)/]
    ],
    css: [
      ["tk-com", /\/\*[\s\S]*?\*\//],
      ["tk-str", /"[^"]*"/],
      ["tk-num", /#[0-9a-fA-F]{3,6}\b|\b\d+(?:\.\d+)?(?:px|em|rem|%|vh|vw)?\b/],
      ["tk-prop", /[a-z-]+(?=\s*:)/],
      ["tk-sel", /[.#][\w-]+|\b(?:html|body|h1|h2|h3|p|span|div|button|main|section|h1)\b/]
    ],
    ts: [
      ["tk-com", /\/\/[^\n]*/],
      ["tk-str", /"[^"\n]*"|'[^'\n]*'|`[^`]*`/],
      ["tk-kw", /\b(?:import|export|default|type|const|let|return|from)\b/],
      ["tk-type", /\b(?:AppDefinition|CounterState|number|string|boolean)\b/],
      ["tk-fn", /\b[A-Za-z_]\w*(?=\s*\()/],
      ["tk-num", /\b\d+\b/]
    ]
  };

  function escapeHtml(text) {
    return text
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;");
  }

  function highlight(code, lang) {
    var rules = RULES[lang];
    if (!rules) {
      return escapeHtml(code);
    }

    var pattern = new RegExp(
      rules
        .map(function (rule) {
          return "(" + rule[1].source + ")";
        })
        .join("|"),
      "g"
    );

    var out = "";
    var last = 0;
    var match;

    while ((match = pattern.exec(code)) !== null) {
      if (match[0].length === 0) {
        pattern.lastIndex += 1;
        continue;
      }

      out += escapeHtml(code.slice(last, match.index));

      var ruleIndex = 0;
      for (var i = 0; i < rules.length; i += 1) {
        if (match[i + 1] !== undefined) {
          ruleIndex = i;
          break;
        }
      }

      out +=
        '<span class="' + rules[ruleIndex][0] + '">' + escapeHtml(match[0]) + "</span>";
      last = match.index + match[0].length;
    }

    return out + escapeHtml(code.slice(last));
  }

  document.querySelectorAll("code[data-lang]").forEach(function (block) {
    block.innerHTML = highlight(block.textContent, block.getAttribute("data-lang"));
  });

  // ---------------------------------------------------------------------------
  // Tab lists: roving focus and arrow keys.
  // ---------------------------------------------------------------------------
  function wireTabs(list, onSelect) {
    var tabs = Array.prototype.slice.call(list.querySelectorAll('[role="tab"]'));
    function select(tab) {
      tabs.forEach(function (other) {
        other.setAttribute("aria-selected", other === tab ? "true" : "false");
        other.setAttribute("tabindex", other === tab ? "0" : "-1");
      });
      onSelect(tab, tabs);
    }
    tabs.forEach(function (tab, index) {
      tab.addEventListener("click", function () { select(tab); });
      tab.addEventListener("keydown", function (event) {
        var to = { ArrowRight: index + 1, ArrowLeft: index - 1, Home: 0, End: tabs.length - 1 }[event.key];
        if (to === undefined) return;
        event.preventDefault();
        var next = tabs[(to + tabs.length) % tabs.length];
        select(next);
        next.focus();
      });
    });
    return { tabs: tabs, select: select };
  }

  function showPanel(tab, tabs) {
    tabs.forEach(function (other) {
      document.getElementById(other.getAttribute("aria-controls")).hidden = other !== tab;
    });
  }

  var fileTabs = document.getElementById("file-tabs");
  if (fileTabs) wireTabs(fileTabs, showPanel);

  var appTabs = document.getElementById("app-tabs");
  if (appTabs) {
    wireTabs(appTabs, function (tab, tabs) {
      showPanel(tab, tabs);
      var name = tab.getAttribute("data-template");
      document.getElementById("app-cmd").textContent = "--template " + name;
      document.getElementById("apps").setAttribute("data-app", name);
      if (tab.scrollIntoView) tab.scrollIntoView({ block: "nearest", inline: "nearest" });
    });
    // Hidden screenshots are lazy; fetch them once the page has loaded so switching is instant.
    window.addEventListener("load", function () {
      document.querySelectorAll("img[data-later]").forEach(function (img) { img.loading = "eager"; });
    });
  }

  var menu = document.querySelector(".nav-menu");
  if (menu) {
    menu.addEventListener("click", function (event) {
      if (event.target.closest("a")) menu.open = false;
    });
    document.addEventListener("click", function (event) {
      if (!menu.contains(event.target)) menu.open = false;
    });
    menu.addEventListener("keydown", function (event) {
      if (event.key !== "Escape") return;
      menu.open = false;
      menu.querySelector("summary").focus();
    });
  }

  // ---------------------------------------------------------------------------
  // Copy buttons copy the code they sit beside, or the file open in the editor.
  // ---------------------------------------------------------------------------
  document.querySelectorAll(".copy").forEach(function (button) {
    button.addEventListener("click", function () {
      var text = "";

      if (button.hasAttribute("data-copy-active")) {
        var visible = button.closest(".editor").querySelector(".panel:not([hidden]) code");
        text = visible ? visible.textContent : "";
      } else {
        var block = button.parentElement.querySelector("code");
        text = block ? block.textContent : "";
      }

      var original = button.textContent;

      function done(label) {
        button.textContent = label;
        button.classList.toggle("is-done", label === "Copied");
        window.setTimeout(function () {
          button.textContent = original;
          button.classList.remove("is-done");
        }, 1600);
      }

      try {
        navigator.clipboard.writeText(text).then(
          function () {
            done("Copied");
          },
          function () {
            done("Copy failed");
          }
        );
      } catch (error) {
        done("Copy failed");
      }
    });
  });

  // ---------------------------------------------------------------------------
  // Mark the navigation link for the section currently in view.
  // ---------------------------------------------------------------------------
  var navLinks = document.querySelectorAll(".nav-links a[href^='#']");

  if ("IntersectionObserver" in window) {
    var activeObserver = new IntersectionObserver(
      function (entries) {
        entries.forEach(function (entry) {
          if (!entry.isIntersecting) {
            return;
          }
          navLinks.forEach(function (link) {
            var current = link.getAttribute("href") === "#" + entry.target.id;
            if (current) {
              link.setAttribute("aria-current", "true");
            } else {
              link.removeAttribute("aria-current");
            }
          });
        });
      },
      { rootMargin: "-45% 0px -50% 0px" }
    );

    // Sections without a link are observed too, so the previous link does not stay marked.
    document.querySelectorAll("main > section").forEach(function (section) {
      activeObserver.observe(section);
    });
  }
})();
