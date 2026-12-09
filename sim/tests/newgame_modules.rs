// engine.newgame.triangle and engine.newgame.delaunay as the Lua side sees them (sim/src/newgame.rs
// over crates/stellar-newgame): the tables they take and give, on a square and its centre, and the
// errors. The geometry itself was checked against the deleted Lua (crates/stellar-newgame/README.md).

use stellar_sim::mlua::Lua;

const SCRIPT: &str = r#"
local triangle = require("engine.newgame.triangle")
local delaunay = require("engine.newgame.delaunay")
local out = {}
local function check(what, got, want)
    if got ~= want then out[#out + 1] = what .. ": got " .. tostring(got) .. ", want " .. tostring(want) end
end
local function list(edges)
    local s = {}
    for i, e in ipairs(edges) do
        check("edge " .. i .. " is a pair", #e, 2)
        s[#s + 1] = e[1] .. "-" .. e[2]
    end
    return table.concat(s, " ")
end
local function sorted(edges)
    local s = {}
    for _, e in ipairs(edges) do s[#s + 1] = math.min(e[1], e[2]) .. "-" .. math.max(e[1], e[2]) end
    table.sort(s)
    return table.concat(s, " ")
end

-- a square and its centre: the four sides and the four spokes
local xs, ys = { 0, 1000, 1000, 0, 500 }, { 0, 0, 1000, 1000, 500 }
local want = "1-2 1-4 1-5 2-3 2-5 3-4 3-5 4-5"
local te = triangle.edges(xs, ys)
check("triangle.edges", sorted(te), want)
check("triangle.edges order", list(te), TRIANGLE_ORDER)
check("triangle.edges, no points", #triangle.edges({}, {}), 0)
check("triangle.edges, one point", #triangle.edges({ 3 }, { 4 }), 0)

local t = delaunay.triangulate(xs, ys)
check("type", type(t), "userdata")
check("t.n", t.n, 5)
check("t.ntris", t.ntris, 4)
local de = delaunay.edges(t)
check("delaunay.edges", list(de), want)

-- the centre's cell is the square of the circumcentres around it: its centroid is the centre; the
-- corners are on the hull and stay where they are
local nx, ny = delaunay.relax(xs, ys, t, -50000, 50000)
check("relax tables", type(nx) .. type(ny), "tabletable")
check("relax count", #nx, 5)
for i = 1, 5 do
    check("relax x" .. i, nx[i], xs[i])
    check("relax y" .. i, ny[i], ys[i])
end
check("relax leaves the input", xs[5], 500)
-- a bound inside the cell leaves the point too
local bx = delaunay.relax(xs, ys, t, -10, 10)
check("relax bounded", bx[5], 500)

-- moved off centre, the centre point goes back towards it
local t2 = delaunay.triangulate({ 0, 1000, 1000, 0, 400 }, { 0, 0, 1000, 1000, 450 })
local mx, my = delaunay.relax({ 0, 1000, 1000, 0, 400 }, { 0, 0, 1000, 1000, 450 }, t2, -50000, 50000)
check("relax moves x", mx[5] > 400 and mx[5] < 600, true)
check("relax moves y", my[5] > 450 and my[5] < 550, true)

-- errors
check("not numbers", pcall(triangle.edges, { 1, "x" }, { 1, 2 }), false)
check("ys too short", pcall(triangle.edges, { 1, 2 }, { 1 }), false)
check("not a triangulation", pcall(delaunay.edges, {}), false)
check("relax without one", pcall(delaunay.relax, xs, ys, {}, 0, 1), false)
check("relax, too few points", pcall(delaunay.relax, { 0, 1000 }, { 0, 0 }, t, -50000, 50000), false)
local lx = delaunay.relax({ 0, 1000, 1000, 0, 500, 9 }, { 0, 0, 1000, 1000, 500, 9 }, t, -50000, 50000)
check("relax, extra points left out", #lx, 5)

-- a reload that clears package.loaded finds them again
package.loaded["engine.newgame.triangle"] = nil
check("reload", type(require("engine.newgame.triangle").edges), "function")
return table.concat(out, "\n"), list(te)
"#;

#[test]
fn modules_as_the_lua_sees_them() {
    let lua = Lua::new();
    stellar_sim::newgame::register(&lua).unwrap();
    // Triangle's own order for these points (the game's divide and conquer, not a sort)
    lua.globals().set("TRIANGLE_ORDER", "4-1 1-5 5-4 5-2 2-3 3-5 1-2 3-4").unwrap();
    let (errors, order): (String, String) = lua.load(SCRIPT).eval().unwrap();
    println!("triangle order: {order}");
    assert!(errors.is_empty(), "{errors}");
}
