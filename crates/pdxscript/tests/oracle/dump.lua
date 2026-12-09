-- The Lua side of the oracle: canonical dumps of what the Lua library does, in the same format as
-- dump.rs. Loaded with package.path set to the library's folder.

local ffi = require("ffi")
local pdxscript = require("pdxscript")
local pdxlexer = require("pdxlexer")
local pdxreader = require("pdxreader")
local pdxmath = require("pdxmath")
local pdxast = require("pdxast")
local pdxversions = require("pdxversions")

local concat = table.concat

-- output kept in chunks, so that a save's dump does not make one table of millions of pieces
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

local function b(x) return x and "1" or "0" end

local bits_union = ffi.new("union { double d; uint64_t u; }")
local function num(x)
    if x == nil then return "nil" end
    bits_union.d = x
    return tostring(bits_union.u)
end

-- the static lexer both sides use
local WORDS = {
    yes = 100, no = 101, inline_script = 200, name = 12, a = 15, ["if"] = 300, limit = 3,
    shut = 4, x_op = 1, x_gt = 467, ["@x"] = 400,
}
local function lookup(word) return WORDS[word] end

local M = {}

-- pdxscript -----------------------------------------------------------------------------------

local function tree_block(put, block, lines)
    put("{")
    if lines then put(tostring(block.line) .. "," .. tostring(block.last)) end
    put("," .. s(block.type))
    local function tok(t)
        put(t.quoted and " q" or " u")
        put(s(t.text))
        if lines then put("@" .. t.line) end
    end
    for _, e in ipairs(block) do
        if e.op then
            put("\nS")
            if lines then put(tostring(e.line)) end
            put(" " .. e.op)
            tok(e.key)
            if not e.value then
                put(" u0:")
                if lines then put("@0") end
            elseif e.value.text then
                tok(e.value)
            else
                tree_block(put, e.value, lines)
            end
        elseif e.text then
            put("\nT")
            tok(e)
        elseif e.param then
            put("\nC" .. b(e.negated) .. s(e.param))
            tree_block(put, e, lines)
        else
            put("\nB")
            tree_block(put, e, lines)
        end
    end
    put("\n}")
end

-- the tree, the warnings; or the error
function M.parse(text, name)
    local tree, message = pdxscript.parse(text, name)
    if not tree then
        return "E " .. message, ""
    end
    local put, done = sink()
    tree_block(put, tree, true)
    for _, w in ipairs(tree.warnings) do
        put("\nW " .. w.kind .. " " .. w.line .. " " .. w.col .. " " .. s(w.message))
    end
    return done(), pdxscript.write(tree)
end

-- a whole file's reading only: for the timings
function M.parse_only(text, name)
    return pdxscript.parse(text, name)
end
M.write_tree = pdxscript.write

function M.unescape(text)
    return pdxscript.unescape(text)
end

-- pdxlexer ------------------------------------------------------------------------------------

function M.tokenize(text, version, with_lookup, read_math)
    local profile = pdxlexer.profile(version)
    local calls = pdxlexer.tokenize(text, profile, with_lookup and lookup or nil, read_math)
    local put, done = sink()
    for _, c in ipairs(calls) do
        put(concat({ c.rc, tostring(c.type), b(c.quoted), s(c.text), c.size, c.line, c.pos, c.last,
            b(c.ungot), c.at, s(c.key), tostring(c.fallback), s(c.math), tostring(c.math_line) }, " "))
        put("\n")
    end
    put("error " .. s(calls.error))
    put("\nwarnings " .. concat(calls.warnings, ","))
    put("\nlong " .. calls.long_tokens)
    return done()
end

-- pdxreader -----------------------------------------------------------------------------------

local function rtok(put, t)
    if not t then
        put(" -")
        return
    end
    put(" " .. tostring(t.id) .. b(t.quoted) .. b(t.unevaluated) .. s(t.text))
end

local function rblock(put, block)
    for _, st in ipairs(block) do
        put("\nR")
        rtok(put, st.key)
        rtok(put, st.op)
        rtok(put, st.value)
        rtok(put, st.next)
        if st.block then
            put(" {")
            rblock(put, st.block)
            put("\n}")
        end
    end
end

local function dump_reading(put, r)
    rblock(put, r)
    for _, v in ipairs(r.variables) do put("\nV " .. s(v)) end
    for _, m in ipairs(r.log) do put("\nL " .. s(m)) end
    for _, bug in ipairs(r.bugs) do put("\nG " .. bug.kind .. " " .. bug.line .. " " .. s(bug.message)) end
    put("\ninline " .. r.inline_scripts)
end

local GLOBALS = { g = "7", text = "abc", ["@x"] = "1" }

function M.read(text, version, name, with_lookup, with_globals, with_callback)
    local profile = pdxreader.profile(version)
    local calls, calls_done = sink()
    -- the inline_script callback: records the statement, and reads its block when it opens one
    local function callback(st, reader)
        calls("\nI " .. reader.lex.line)
        rtok(calls, st.key)
        rtok(calls, st.value)
        if st.value and st.value.id == 3 and not st.value.quoted then
            local t = {}
            reader:block(t)
            rblock(calls, t)
        end
        calls("\ne " .. reader.lex.line)
    end
    local ok, r = pcall(pdxreader.read, text, profile, { name = name,
        lookup = with_lookup and lookup or nil, globals = with_globals and GLOBALS or nil,
        inline_script = with_callback and callback or nil })
    if not ok then
        return "RAISED " .. tostring(r)
    end
    local put, done = sink()
    dump_reading(put, r)
    put(calls_done())
    return done()
end

-- pdxast --------------------------------------------------------------------------------------

local function math_expr(put, e)
    if not e then
        put("-")
    elseif e.op == "neg" or e.op == "abs" then
        put("(" .. e.op .. " ")
        math_expr(put, e.operand)
        put(")")
    elseif e.op then
        put("(" .. e.op .. " ")
        math_expr(put, e.left)
        put(" ")
        math_expr(put, e.right)
        put(")")
    elseif e.name then
        put("name " .. s(e.name) .. s(e.text))
    else
        put("number " .. num(e.number) .. s(e.text))
    end
end

local function node(put, n, index)
    put("\n" .. n.kind .. " " .. n.from .. " " .. tostring(n.to))
    if n.kind == "statement" then
        put(" " .. tostring(n.op and index[n.op]) .. b(n.variable) .. b(n.missing_operator))
        node(put, n.key, index)
        if n.value then node(put, n.value, index) else put("\n-") end
    elseif n.kind == "value" then
        put(" " .. index[n.token] .. " " .. n.type)
        if n.type == "string" then
            put(" " .. s(n.value))
        elseif n.type == "number" then
            put(" " .. num(n.value) .. b(n.integer))
        elseif n.type == "bool" then
            put(" " .. b(n.value))
        elseif n.type == "variable" then
            put(" " .. s(n.name))
        elseif n.type == "scope" then
            for _, l in ipairs(n.links) do
                put(" [" .. s(l.prefix) .. "," .. s(l.name) .. "," .. b(l.nullable) .. "]")
            end
        elseif n.type == "parameter" then
            for _, p in ipairs(n.params) do put(" " .. s(p)) end
        elseif n.type == "math" then
            put(" " .. s(n.source) .. " " .. s(n.math_error) .. " ")
            math_expr(put, n.expression)
        end
    elseif n.kind == "block" then
        put(" " .. index[n.open] .. " " .. tostring(n.close and index[n.close]) .. " "
            .. tostring(n.tag and index[n.tag]))
        for _, e in ipairs(n.entries) do node(put, e, index) end
        put("\nend")
    elseif n.kind == "condition" then
        put(" " .. index[n.open] .. " " .. s(n.name) .. b(n.negated) .. " "
            .. tostring(n.close and index[n.close]))
        for _, e in ipairs(n.entries) do node(put, e, index) end
        put("\nend")
    elseif n.kind == "error" then
        put(" " .. index[n.token] .. " " .. s(n.message))
    end
end

local function diagnostics(put, list)
    local lines = {}
    for _, d in ipairs(list) do
        lines[#lines + 1] = concat({ "D", tostring(d.line), tostring(d.col), d.severity, d.code,
            tostring(d.offset and d.offset - 1), s(d.message) }, " ")
    end
    table.sort(lines)
    for _, l in ipairs(lines) do put("\n" .. l) end
end

-- tokens, nodes, diagnostics, the tree pdxscript's way, the requirements
function M.ast(text, version, name, with_lookup)
    local ast = pdxast.parse(text, { name = name, version = version,
        lookup = with_lookup and lookup or nil })
    local put, done = sink()
    local index = {}
    for i, t in ipairs(ast.tokens) do
        index[t] = i - 1
        put(concat({ "t", t.type, t.from, t.to, t.line, t.col, #t.lead }, " ") .. "\n")
    end
    put("trailing " .. #ast.trailing .. " eof " .. ast.eof_line)
    for _, e in ipairs(ast.entries) do node(put, e, index) end
    diagnostics(put, ast.diagnostics)
    put("\nprint " .. b(pdxast.print(ast) == text))
    put("\ntree\n")
    tree_block(put, pdxast.tree(ast), true)
    local r = pdxversions.requirements(ast)
    put("\nused " .. r.used .. "\nbest " .. concat(r.best, ","))
    for _, c in ipairs(r.coverage) do put("\ncov " .. c.version .. " " .. c.known .. " " .. num(c.share)) end
    for _, c in ipairs(r.constraints) do
        put("\ncon " .. s(c.keyword) .. " " .. (c.first - 1) .. " " .. (c.last - 1) .. " " .. c.line
            .. " " .. concat(c.versions, ","))
    end
    return done()
end

-- pdxmath -------------------------------------------------------------------------------------

local VARIABLES = {
    x = "4", y = "abc", z = "-2.5", big = "92233720368547", low = "-9223372036854775808",
    empty = "", dash = "-", dots = "1.2.3", nul = "5\0z", huge = "99999999999999999999",
}
local IDS = { y = 12, x_id = 15 }

function M.math(expr, version, where)
    local profile, why = pdxmath.profile(version)
    if not profile then
        return "none " .. why
    end
    local ok, text, raw, messages, id, crash = pcall(pdxmath.evaluate, expr, profile, function(name)
        if name == "idy" then return "abc", 12 end
        if name == "idx" then return "5", 15 end
        return VARIABLES[name]
    end, where)
    if not ok then
        return "RAISED " .. tostring(text)
    end
    local out = { "text " .. s(text), "raw " .. tostring(raw), "id " .. tostring(id), "crash " .. tostring(crash) }
    for _, m in ipairs(messages) do out[#out + 1] = "L " .. s(m) end
    out[#out + 1] = "literal " .. pdxmath.literal(expr, profile)
    return concat(out, "\n")
end

-- the profiles of a version, of every module
function M.profiles(version)
    local l = pdxlexer.profile(version)
    local r = pdxreader.profile(version)
    local m = pdxmath.profile(version)
    local out = {
        concat({ "lexer", l.version, b(l.comparisons), l.bang, l.nul, b(l.read_math),
            b(l.long_token), b(l.keywords), b(l.uncertain) }, " "),
        concat({ "reader", r.version, r.variables, b(r.located), b(r.math), b(r.inline_script),
            r.close_value or "close", b(r.uncertain), b(r.math_profile) }, " "),
    }
    if m then
        out[#out + 1] = concat({ "math", m.version, m.arithmetic, tostring(m.divisor), b(m.percent),
            m.not_number, b(m.uncertain) }, " ")
    else
        local _, why = pdxmath.profile(version)
        out[#out + 1] = "math none " .. why
    end
    return concat(out, "\n")
end

function M.keyword(word)
    local v = pdxversions.keyword(word)
    return v and concat(v, ",") or "nil"
end

function M.collect()
    collectgarbage("collect")
end

return M
