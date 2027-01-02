import sys, collections
src = open("crates/ember/tests/tries_shell.py").read().replace("\nmain()", "\n").replace("Path(__file__)", "Path('crates/ember/tests/x')")
exec(src)
def one(a):
    shell, how = a
    t = Terminal(shell)
    try:
        (t.game / "serve.py").write_text("import time\nprint('up',flush=True)\ntime.sleep(60)\n")
        t.type("add-zsh-hook precmd _p 2>/dev/null; _p() { print -r -- \"code=$? what=$_ember_what\" >> $HOME/p; }") if "zsh" in shell else None
        if how == "trace" and "zsh" in shell: t.type("functions -t _ember_zsh_after _ember_end")
        os.write(t.fd, b"python3 serve.py\n"); time.sleep(how if isinstance(how, float) else 1.5)
        os.write(t.fd, b"\x03"); seen = t.ready()
        code = t.says("echo c=$?")
        n = [(x["what"], x["ok"]) for x in t.notes(1)]
        p = t.home / "p"
        return f"{shell} {how} notes={n} {code} hook={p.read_text()[:200] if p.exists() else None!r}" + ("" if n == [("run", True)] and how != "trace" else f" seen={seen!r}")
    finally:
        t.close()
jobs = [("zsh", 1.5)] * 12 + [("bash", 1.5)] * 6 + [("zsh", 3.0)] * 6 + [("zsh", "trace")] * 3
with ThreadPoolExecutor(6) as p:
    for k, v in collections.Counter(p.map(one, jobs)).items(): print(v, k, "\n")
