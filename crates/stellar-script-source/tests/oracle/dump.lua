-- The Lua side of the oracle: canonical dumps of what lua/stellar/script/source.lua does, in the
-- same format as the Rust side (oracle.rs). Loaded with package.path set to lua/ and the pdxscript
-- library; `RUST` holds the simulation's vfs_* functions unless the state is the plain one.

local pdxscript = require("pdxscript")
local source = require("stellar.script.source")

local concat = table.concat
local M = {}

local function sink()
    local chunks, out, n = {}, {}, 0
    local function put(s)
        n = n + 1
        out[n] = s
        if n == 4096 then
            chunks[#chunks + 1] = concat(out, "", 1, n)
            n = 0
        end
    end
    local function done()
        chunks[#chunks + 1] = concat(out, "", 1, n)
        n = 0
        return concat(chunks)
    end
    return put, done
end

local function s(x)
    if x == nil then return "nil" end
    x = tostring(x)
    return #x .. ":" .. x
end

local function tok(put, t)
    put((t.quoted and " q" or " u") .. s(t.text) .. "@" .. tostring(t.line))
end

local function block(put, b)
    put("{" .. tostring(b.line) .. "," .. tostring(b.last) .. "," .. s(b.type))
    for _, e in ipairs(b) do
        if e.op then
            put("\nS" .. e.line .. " " .. e.op)
            tok(put, e.key)
            if e.value.text then
                tok(put, e.value)
            else
                block(put, e.value)
            end
        elseif e.text then
            put("\nT")
            tok(put, e)
        elseif e.param then
            put("\nC" .. (e.negated and "1" or "0") .. s(e.param))
            block(put, e)
        else
            put("\nB")
            block(put, e)
        end
        if e.inline then
            put(" ~" .. s(e.inline))
        end
    end
    put("\n}")
end

local function sorted_keys(t)
    local keys = {}
    for k in pairs(t) do
        keys[#keys + 1] = k
    end
    table.sort(keys)
    return keys
end

local function errors_of(put, errors)
    for _, e in ipairs(errors) do
        put("\nX " .. s(e))
    end
end

local fs, defs

function M.open(game_dir, documents_dir)
    if documents_dir then
        local mods, message
        fs, mods, message = source.game_filesystem(game_dir, documents_dir)
        assert(message == nil, message)
    else
        fs = source.filesystem(game_dir)
    end
    defs = {}
end

function M.enabled_mods(documents_dir)
    local mods, message = source.enabled_mods(documents_dir)
    if not mods then
        return "E " .. message
    end
    local put, done = sink()
    for _, m in ipairs(mods) do
        put("\nmod " .. s(m.descriptor) .. s(m.name) .. s(m.path) .. s(m.archive))
        for _, r in ipairs(sorted_keys(m.replace)) do
            put(" " .. s(r))
        end
    end
    return done()
end

function M.files(dir, extension)
    return concat(source.files(fs, dir, extension), "\n")
end

function M.path(relative)
    return fs:path(relative) or "nil"
end

function M.parse(relative)
    local tree, message = source.parse(fs, relative)
    if not tree then
        return "E " .. message
    end
    local put, done = sink()
    block(put, tree)
    return done()
end

function M.definitions(dir)
    local d, errors, vars = source.definitions(fs, dir)
    defs[dir] = d
    local put, done = sink()
    for _, name in ipairs(sorted_keys(d)) do
        local x = d[name]
        local last = x.last == math.huge and "huge" or tostring(x.last)
        put("\nD " .. s(name) .. s(x.file) .. s(x.path) .. " " .. x.line .. " " .. last .. " ")
        block(put, x.block)
    end
    errors_of(put, errors)
    for _, file in ipairs(sorted_keys(vars)) do
        local v = vars[file]
        put("\nF " .. s(file))
        if v then
            for _, k in ipairs(sorted_keys(v)) do
                put(" " .. s(k) .. s(v[k]))
            end
        else
            put(" false")
        end
    end
    return done()
end

local function template_of(put, t)
    put("\ntext " .. s(t.text))
    for _, b in ipairs(t.blocks) do
        put("\nP " .. (b.first - 1) .. " " .. (b.last - 1) .. " " .. s(b.name) .. (b.negated and "!" or "") .. s(b.content))
    end
end

-- args: a flat list name, value, name, value, ...
local function pairs_of(args)
    local out = {}
    for i = 1, #args, 2 do
        out[#out + 1] = { args[i], args[i + 1] }
    end
    return out
end

-- the instance (and the errors); with `template`, the definition's template too
function M.instantiate(dir, name, args, where, template)
    local def = defs[dir][name]
    local errors = {}
    local tree, message = source.instantiate(fs, def, pairs_of(args), errors, where)
    local put, done = sink()
    if template then
        template_of(put, def.template)
        put("\n")
    end
    if tree then
        block(put, tree)
    else
        put("E " .. message)
    end
    errors_of(put, errors)
    return done()
end

local function expansion(b, where)
    local errors, used = {}, {}
    local x = source.expand(fs, b, errors, 0, where, nil, used)
    local put, done = sink()
    if x == b then
        put("same")
    else
        block(put, x)
    end
    errors_of(put, errors)
    for _, file in ipairs(sorted_keys(used)) do
        put("\nU " .. s(file))
    end
    return done()
end

function M.expand_file(relative)
    local tree = assert(source.parse(fs, relative))
    return expansion(tree, "file: " .. relative)
end

function M.expand_def(dir, name)
    local def = defs[dir][name]
    return expansion(def.block, "file: " .. def.file)
end

-- source.expand of a block holding one entry of a file
function M.expand_entry(relative, i)
    local tree = assert(source.parse(fs, relative))
    local errors = {}
    local one = { tree[i] }
    local x = source.expand(fs, one, errors, 0, "file: " .. relative)
    local put, done = sink()
    if x == one then
        put("same")
    else
        x.line, x.last = 1, nil
        block(put, x)
    end
    errors_of(put, errors)
    return done()
end

function M.template(text, args)
    local t = source.template(text)
    local params = {}
    for _, a in ipairs(pairs_of(args)) do
        params[a[1]] = a[2]
    end
    local put, done = sink()
    template_of(put, t)
    put("\ngenerated " .. s(source.generate(t, params)))
    return done()
end

-- the work alone, for the timings (examples/bench.rs)
M.source = source
M.pdxscript = pdxscript
function M.fs()
    return fs
end
function M.defs(dir)
    return defs[dir]
end

return M
