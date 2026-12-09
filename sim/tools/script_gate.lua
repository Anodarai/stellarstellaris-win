-- The gate for replacing lib/stellar-lua-pdxscript/pdxscript.lua and lua/stellar/script/source.lua
-- with sim/src/script_source: the Rust modules (require "pdxscript", "stellar.script.source")
-- against copies of the Lua ones in the same VM, on every file of a game folder and its mods.
-- Run by sim/examples/script_gate.rs, which sets GATE:
--   GATE = { game_dir, documents (or nil), files = { relative paths }, lua_pdxscript, lua_source,
--            quick (a fraction of the files, for a smoke run) }
-- It needs the Lua copies, so it runs at the commit that has them (the one before they were deleted).
--
-- What is compared (tables deeply: array part in order, hash keys and values, shared sub-tables
-- (a table seen twice in one result is the same table in the other), no metatables; the order a
-- pairs visits the hash keys in is counted apart):
--   parse       every file: tree or message, warnings, and write(tree) four ways (each parser's
--               tree, each writer)
--   expand      every file of common/ and events/ (and the inline scripts): the file's tree, each
--               top-level statement's block and `{ entry }`, with errors and used
--   definitions every folder of common/: definitions, errors, vars
--   instantiate every scripted trigger, effect and value, with no arguments and with every
--               parameter its text mentions
--   files/path/read, enabled_mods and game_filesystem
local G = GATE
local function load_old(path, env)
    local f = assert(loadfile(path))
    setfenv(f, setmetatable(env or {}, { __index = _G }))
    return f()
end
local old_pdx = load_old(G.lua_pdxscript)
local old_src = load_old(G.lua_source, { require = function(n)
    if n == "pdxscript" then return old_pdx end
    return require(n)
end })
local new_pdx, new_src = require("pdxscript"), require("stellar.script.source")
assert(new_pdx ~= old_pdx and new_src ~= old_src, "the Rust modules are not in place")
local clock = RUST.clock

local function plain_key(k, n)
    return not (type(k) == "number" and k >= 1 and k <= n and k == math.floor(k))
end

local order_diffs = 0
-- same(a, b, map) -> true | false, path
local function same(a, b, map)
    local ta = type(a)
    if ta ~= type(b) then return false, " (" .. ta .. " vs " .. type(b) .. ")" end
    if ta ~= "table" then
        if a ~= b and not (a ~= a and b ~= b) then return false, " (" .. tostring(a) .. " vs " .. tostring(b) .. ")" end
        return true
    end
    local seen = map[a]
    if seen ~= nil then
        if seen ~= b then return false, " (a shared table is two tables)" end
        return true
    end
    map[a] = b
    if getmetatable(a) ~= getmetatable(b) then return false, " (metatables)" end
    local na, nb = #a, #b
    if na ~= nb then return false, " (length " .. na .. " vs " .. nb .. ")" end
    for i = 1, na do
        local ok, where = same(a[i], b[i], map)
        if not ok then return false, "[" .. i .. "]" .. where end
    end
    local ka, kb = {}, {}
    for k in pairs(a) do if plain_key(k, na) then ka[#ka + 1] = k end end
    for k in pairs(b) do if plain_key(k, nb) then kb[#kb + 1] = k end end
    if #ka ~= #kb then
        local only = {}
        for _, k in ipairs(ka) do if rawget(b, k) == nil then only[#only + 1] = tostring(k) end end
        for _, k in ipairs(kb) do if rawget(a, k) == nil then only[#only + 1] = "+" .. tostring(k) end end
        return false, " (keys " .. #ka .. " vs " .. #kb .. ": " .. table.concat(only, ",") .. ")"
    end
    for i, k in ipairs(ka) do
        if kb[i] ~= k then order_diffs = order_diffs + 1 break end
    end
    for _, k in ipairs(ka) do
        local vb = rawget(b, k)
        if vb == nil then return false, " (key " .. tostring(k) .. " missing)" end
        local ok, where = same(rawget(a, k), vb, map)
        if not ok then return false, "." .. tostring(k) .. where end
    end
    return true
end

local checks, failures, shown = 0, 0, 0
local counts = {}
local function count(what, n) counts[what] = (counts[what] or 0) + (n or 1) end
local function fail(what, name, detail)
    failures = failures + 1
    if shown < 40 then
        shown = shown + 1
        print(string.format("DIFFERENCE %s %s%s", what, name, detail and (": " .. detail) or ""))
    end
end
local function compare(what, name, a, b)
    checks = checks + 1
    local ok, where = same(a, b, {})
    if not ok then fail(what, name, where) end
    return ok
end
local function describe(a, b)
    if type(a) == "string" and type(b) == "string" then
        local i = 1
        while i <= #a and a:byte(i) == b:byte(i) do i = i + 1 end
        return string.format("first difference at byte %d (%d vs %d bytes): %q vs %q", i, #a, #b,
            a:sub(math.max(1, i - 20), i + 20), b:sub(math.max(1, i - 20), i + 20))
    end
    return tostring(a) .. " vs " .. tostring(b)
end
local function equal(what, name, a, b)
    checks = checks + 1
    if a ~= b then fail(what, name, describe(a, b)) end
end

local function every(n)
    local q = G.quick or 1
    return q <= 1 or n % q == 0
end

local game_dir = G.game_dir
local function make(src, mods)
    return mods and src.filesystem(game_dir, mods) or src.filesystem(game_dir)
end

-- the mods the launcher enabled, from both implementations
local mods_a
if G.documents then
    local msg_a, mods_b, msg_b
    mods_a, msg_a = old_src.enabled_mods(G.documents)
    mods_b, msg_b = new_src.enabled_mods(G.documents)
    compare("enabled_mods", "list", mods_a, mods_b)
    equal("enabled_mods", "message", msg_a, msg_b)
    local fa, ma, ea = old_src.game_filesystem(game_dir, G.documents)
    local fb, mb, eb = new_src.game_filesystem(game_dir, G.documents)
    compare("game_filesystem", "mods", ma, mb)
    equal("game_filesystem", "message", ea, eb)
    equal("game_filesystem", "vfs", fa.vfs, fb.vfs)
end
local mod_count = mods_a and #mods_a or 0

local fs_a, fs_b = make(old_src, mods_a), make(new_src, mods_a)
equal("filesystem", "vfs", fs_a.vfs, fs_b.vfs)
equal("filesystem", "game_dir", fs_a.game_dir, fs_b.game_dir)
compare("filesystem", "roots", fs_a.roots, fs_b.roots)

-- listings, paths and texts
local texts = {}
local read_bytes = 0
for _, rel in ipairs(G.files) do
    local pa, pb = fs_a:path(rel), fs_b:path(rel)
    equal("path", rel, pa, pb)
    local ta, ma = fs_a:read(rel)
    local tb, mb = fs_b:read(rel)
    equal("read", rel, ta, tb)
    equal("read message", rel, ma, mb)
    if ta then texts[#texts + 1] = { rel, ta }; read_bytes = read_bytes + #ta end
end
count("files read", #texts)
for _, dir in ipairs({ "common", "events", "common/scripted_triggers", "common/inline_scripts", "localisation", "gfx", "interface", "map/galaxy" }) do
    for _, ext in ipairs({ "txt", "yml", "gui", "gfx" }) do
        compare("files", dir .. "." .. ext, fs_a:files(dir, ext), fs_b:files(dir, ext))
        compare("source.files", dir .. "." .. ext, old_src.files(game_dir, dir, ext), new_src.files(game_dir, dir, ext))
    end
    compare("files (no extension)", dir, fs_a:files(dir), fs_b:files(dir))
end

-- parse
local t_old, t_new = 0, 0
collectgarbage()
for i, f in ipairs(texts) do
    local rel, text = f[1], f[2]
    local t0 = clock()
    local ta, ma = old_pdx.parse(text, rel)
    local t1 = clock()
    local tb, mb = new_pdx.parse(text, rel)
    local t2 = clock()
    t_old, t_new = t_old + (t1 - t0), t_new + (t2 - t1)
    count("parsed")
    if ta == nil then count("parse errors") end
    equal("parse message", rel, ma, mb)
    if ta and tb then
        compare("parse", rel, ta, tb)
        if every(i) then
            local wa, wb = old_pdx.write(ta), new_pdx.write(tb)
            equal("write (each its own)", rel, wa, wb)
            equal("write (Rust on the Lua tree)", rel, new_pdx.write(ta), wa)
            equal("write (Lua on the Rust tree)", rel, old_pdx.write(tb), wa)
            count("written")
        end
        count("warnings", #ta.warnings)
    elseif (ta == nil) ~= (tb == nil) then
        fail("parse", rel, "one parses, the other does not")
    end
    if i % 500 == 0 then collectgarbage() end
end
print(string.format("parse: %d files, %.1f MB: Lua %.3f s, Rust %.3f s (%.1fx) [same VM, one thread, trees dropped]",
    #texts, read_bytes / 1e6, t_old, t_new, t_old / math.max(t_new, 1e-9)))

-- pdxscript.parse with no name, unescape, and hand-built trees
do
    local a, b = old_pdx.parse("x = 1"), new_pdx.parse("x = 1")
    compare("parse", "no name", a, b)
    for _, s in ipairs({ "a", "a\\\\b", 'say \\"hi\\"', "\\\\[x]", "" }) do
        equal("unescape", s, old_pdx.unescape(s), new_pdx.unescape(s))
    end
    local built = { line = 1, { key = { text = "a", line = 1 }, op = "=", value = { text = 5, line = 1 }, line = 1 },
        { text = 2.5 }, { text = "q", quoted = true }, { type = "rgb", { text = "1" }, { text = "2" } },
        { param = "P", negated = true, { key = { text = "k", quoted = true }, op = "<=", value = { type = "hsv", { text = "1" } } } } }
    equal("write", "a hand-built tree", old_pdx.write(built), new_pdx.write(built))
    count("hand-built trees")
end

-- expand, definitions, instantiate
local function expand_both(rel, a_tree, b_tree, a_block, b_block, tag)
    local ea, eb, ua, ub = {}, {}, {}, {}
    local oka, ra = pcall(old_src.expand, fs_a, a_block, ea, 0, "file: " .. rel, nil, ua)
    local okb, rb = pcall(new_src.expand, fs_b, b_block, eb, 0, "file: " .. rel, nil, ub)
    equal("expand ok " .. tag, rel, oka, okb)
    if oka and okb then
        local map = {}
        -- the unchanged block is the very table in both
        equal("expand unchanged " .. tag, rel, ra == a_block, rb == b_block)
        compare("expand " .. tag, rel, ra, rb)
        compare("expand errors " .. tag, rel, ea, eb)
        compare("expand used " .. tag, rel, ua, ub)
        count("expanded")
        if ra ~= a_block then count("changed by expand") end
    elseif not oka then
        count("expand errors raised")
    end
end

local files_done = 0
for i, f in ipairs(texts) do
    local rel = f[1]
    if (rel:find("^common/") or rel:find("^events/")) and rel:find("%.txt$") and every(i) then
        local ta, tb = old_src.parse(fs_a, rel), new_src.parse(fs_b, rel)
        if ta and tb then
            files_done = files_done + 1
            expand_both(rel, ta, tb, ta, tb, "file")
            for j, e in ipairs(ta) do
                local f2 = tb[j]
                if e.op and e.value and e.value.text == nil then
                    expand_both(rel, ta, tb, e.value, f2.value, "block")
                end
                if j <= 3 then expand_both(rel, ta, tb, { e }, { f2 }, "entry") end
            end
            -- the cache: the same tree again
            equal("parse cached", rel, old_src.parse(fs_a, rel) == ta, new_src.parse(fs_b, rel) == tb)
            fs_a.parsed[rel], fs_b.parsed[rel] = nil, nil
        end
    end
end
count("files expanded", files_done)

-- definitions
local folders = { "common" }
for _, d in ipairs(fs_b.rust.vfs_dirs(fs_b.vfs, "common")) do folders[#folders + 1] = d end
local trigger_like = {}
local t_def_old, t_def_new = 0, 0
for _, folder in ipairs(folders) do
    if #fs_b:files(folder, "txt") > 0 and not folder:find("^common/inline_scripts") then
        local t0 = clock()
        local da, ea, va = old_src.definitions(fs_a, folder)
        local t1 = clock()
        local db, eb, vb = new_src.definitions(fs_b, folder)
        local t2 = clock()
        t_def_old, t_def_new = t_def_old + (t1 - t0), t_def_new + (t2 - t1)
        compare("definitions", folder, da, db)
        compare("definitions errors", folder, ea, eb)
        compare("definitions vars", folder, va, vb)
        count("definition folders")
        for name, d in pairs(da) do
            count("definitions")
            if folder == "common/scripted_triggers" or folder == "common/scripted_effects" or folder == "common/script_values" then
                trigger_like[#trigger_like + 1] = { folder, name, d, db[name] }
            end
        end
        collectgarbage()
    end
end
print(string.format("definitions: %d folders: Lua %.3f s, Rust %.3f s", counts["definition folders"] or 0, t_def_old, t_def_new))

-- instantiate
table.sort(trigger_like, function(x, y) return x[1] .. x[2] < y[1] .. y[2] end)
local params_of = function(db)
    -- every $NAME$ / $NAME|default$ in the text of the definition's file
    local text = fs_a:read(db.file) or ""
    local out, seen = {}, {}
    for name in text:gmatch("%$([%w_]+)[|%$]") do
        if not seen[name] then seen[name] = true out[#out + 1] = { name, "7" } end
    end
    return out
end
for i, x in ipairs(trigger_like) do
    if every(i) then
        local folder, name, da, db = x[1], x[2], x[3], x[4]
        local label = folder .. ":" .. name
        for round = 1, 2 do
            local args = round == 2 and params_of(da) or {}
            local ea, eb = {}, {}
            local ba, ma = old_src.instantiate(fs_a, da, args, ea, "file: x")
            local bb, mb = new_src.instantiate(fs_b, db, args, eb, "file: x")
            equal("instantiate message " .. round, label, ma, mb)
            equal("instantiate nil " .. round, label, ba == nil, bb == nil)
            if ba and bb then
                compare("instantiate " .. round, label, ba, bb)
                compare("instantiate errors " .. round, label, ea, eb)
            end
            count("instances")
            if ba == nil then count("instance errors") end
        end
    end
end

print("compared: " .. (function()
    local keys = {}
    for k in pairs(counts) do keys[#keys + 1] = k end
    table.sort(keys)
    for i, k in ipairs(keys) do keys[i] = counts[k] .. " " .. k end
    return table.concat(keys, ", ")
end)())
print(string.format("GATE: %d checks, %d differences (%d mods; hash-key visit order differed in %d tables)", checks, failures, mod_count, order_diffs))
return failures
