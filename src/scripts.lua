local pcall, error, type, tostring, select = pcall, error, type, tostring, select
local pairs, setmetatable, getmetatable, rawset, loadstring, ipairs = pairs, setmetatable, getmetatable, rawset, loadstring, ipairs
local unpack, format, concat = unpack, string.format, table.concat
local find, gsub, rep, sub, tonumber = string.find, string.gsub, string.rep, string.sub, tonumber
local lower, find_version, next = string.lower, string.match, next
local globals, inner, server, runner = _G, {}, {}, nil

local contents = { [globals] = inner }

local function locked(values)
    local table = setmetatable({}, {
        __index = values,
        __newindex = function() error('Attempt to modify a readonly table', 2) end,
        __metatable = false,
    })
    contents[table] = values
    return table
end

local function refuse(text) error({ err = 'ERR ' .. text }, 0) end

local function checked_text(value, name)
    if type(value) == 'number' then return tostring(value) end
    if type(value) == 'string' then return value end
    local found = value == nil and 'no value' or type(value)
    error("bad argument #1 to '" .. name .. "' (string expected, got " .. found .. ')', 3)
end

local run_search = searchtext

local function search(kind, text, pattern, start)
    local succeeded, first, last, captures = run_search(kind, text, pattern, start)
    if not succeeded then error(first, 3) end
    return first, last, captures
end

local function find_start(text, start)
    start = tonumber(start or 1) or error('number expected', 3)
    return start < 0 and #text + start + 1 or start
end

string.find = function(text, pattern, start, is_plain)
    text, pattern = checked_text(text, 'find'), checked_text(pattern, 'find')
    local first, last, captures = search(is_plain and 'plain' or 'find', text, pattern, find_start(text, start))
    if not first then return nil end
    return first, last, unpack(captures)
end
string.match = function(text, pattern, start)
    text, pattern = checked_text(text, 'match'), checked_text(pattern, 'match')
    local first, _, captures = search('match', text, pattern, find_start(text, start))
    if not first then return nil end
    return unpack(captures)
end
string.gmatch = function(text, pattern)
    text, pattern = checked_text(text, 'gmatch'), checked_text(pattern, 'gmatch')
    local place = 1
    return function()
        if place > #text + 1 then return nil end
        local first, last, captures = search('gmatch', text, pattern, place)
        if not first then
            place = #text + 2
            return nil
        end
        place = last < first and first + 1 or last + 1
        return unpack(captures)
    end
end
string.gfind = string.gmatch

local function find_replacement(replacement, whole, captures)
    if type(replacement) == 'function' then return replacement(unpack(captures)) end
    if type(replacement) == 'table' then return replacement[captures[1]] end
    return (gsub(replacement, '%%(.?)', function(mark)
        if mark == '0' then return whole end
        if not find(mark, '%d') then return mark == '' and '\0' or mark end
        return captures[tonumber(mark)] or error('invalid capture index', 0)
    end))
end

string.gsub = function(text, pattern, replacement, most)
    text, pattern = checked_text(text, 'gsub'), checked_text(pattern, 'gsub')
    if type(replacement) == 'number' then replacement = tostring(replacement) end
    if type(replacement) ~= 'string' and type(replacement) ~= 'table' and type(replacement) ~= 'function' then
        error("bad argument #2 to 'gsub' (string/function/table expected)", 2)
    end
    local parts, place, count = {}, 1, 0
    most = most or #text + 1
    while count < most and place <= #text + 1 do
        local first, last, captures = search('gsub', text, pattern, place)
        if not first then break end
        local whole = sub(text, first, last)
        local value = find_replacement(replacement, whole, captures) or whole
        if type(value) ~= 'string' and type(value) ~= 'number' then
            error('invalid replacement value (a ' .. type(value) .. ')', 2)
        end
        parts[#parts + 1] = sub(text, place, first - 1)
        parts[#parts + 1] = value
        if last < first then parts[#parts + 1] = sub(text, first, first) end
        place, count = last < first and first + 1 or last + 1, count + 1
        if sub(pattern, 1, 1) == '^' then break end
    end
    parts[#parts + 1] = sub(text, place)
    return concat(parts), count
end
string.rep = function(text, count)
    if #text == 0 or count < 1 then return '' end
    if #text * count > 2 ^ 29 then error('resulting string too large', 2) end
    return rep(text, count)
end
string.dump = nil
getmetatable('').__metatable = false

inner.unpack = function(values, first, last)
    local room = 8000 - (last and 3 or first and 2 or 1)
    first, last = first or 1, last or #values
    if not (last - first < room) then error('too many results to unpack', 2) end
    return unpack(values, first, last)
end
inner.rawset = function(values, key, value)
    if getmetatable(values) == false then error('Attempt to modify a readonly table', 2) end
    return rawset(values, key, value)
end
inner.loadstring = function(text, name)
    if sub(text, 1, 1) == '\27' then return nil, 'only text can be loaded' end
    return loadstring(text, name)
end
inner.load = function(read, name)
    local parts = {}
    for part in read do
        if part == '' then break end
        parts[#parts + 1] = part
    end
    return inner.loadstring(concat(parts), name or '=(load)')
end

inner.pairs = function(...)
    local values = ...
    if type(values) ~= 'table' then
        local found = select('#', ...) == 0 and 'no value' or type(values)
        error("bad argument #1 to 'pairs' (table expected, got " .. found .. ')', 2)
    end
    local source = contents[values]
    if not source then return next, values end
    return function(_, key) return next(source, key) end, values
end

local function pass(...)
    local words = { ... }
    for position = 1, select('#', ...) do
        local kind = type(words[position])
        if kind == 'number' then
            words[position] = format('%.17g', words[position])
        elseif kind ~= 'string' then
            return { err = 'ERR Command arguments must be strings or integers' }
        end
    end
    return runner(words)
end

server.pcall = pass
server.call = function(...)
    local reply = pass(...)
    if type(reply) == 'table' and reply.err then error(reply, 0) end
    return reply
end
server.error_reply = function(text)
    return { err = find(text, ' ', 1, true) and text or 'ERR ' .. text }
end
server.status_reply = function(text) return { ok = text } end
server.sha1hex = sha1hex
server.setresp = setresp
server.replicate_commands = function() return true end
server.log = function() end
server.breakpoint = function() return false end
server.debug = function() end
server.REPL_NONE, server.REPL_AOF, server.REPL_REPLICA, server.REPL_SLAVE, server.REPL_ALL = 0, 1, 2, 2, 3
server.set_repl = function(...)
    if select('#', ...) ~= 1 then refuse('server.set_repl() requires one argument.') end
    local places = tonumber((...)) or 0
    if places <= -1 or places >= 4 then
        refuse('Invalid replication flags. Use REPL_AOF, REPL_REPLICA, REPL_ALL or REPL_NONE.')
    end
end

local is_known = isknown
server.acl_check_cmd = function(...)
    local words = { ... }
    if select('#', ...) == 0 then refuse('Please specify at least one argument for this call') end
    for position = 1, select('#', ...) do
        local kind = type(words[position])
        if kind ~= 'string' and kind ~= 'number' then
            refuse('Command arguments must be strings or integers')
        end
    end
    if not is_known(words) then refuse('Invalid command passed to server.acl_check_cmd()') end
    return true
end

local major, minor, patch = find_version(ownversion, '(%d+)%.(%d+)%.(%d+)')
server.SERVER_NAME = 'hotkeep'
server.REDIS_VERSION, server.VALKEY_VERSION = ownversion, ownversion
server.REDIS_VERSION_NUM = major * 65536 + minor * 256 + patch
server.VALKEY_VERSION_NUM = server.REDIS_VERSION_NUM

local create, wrap, running, check_run = coroutine.create, coroutine.wrap, coroutine.running, checkrun
local threads = coroutinesmade

local function make(name, run)
    check_run()
    local succeeded, made = pcall(create, run)
    if not succeeded then error((gsub(made, "'%?'", "'" .. name .. "'")), 3) end
    return made
end

coroutine.create = function(run)
    local thread = make('create', run)
    threads[thread] = true
    return thread
end
coroutine.wrap = function(run)
    make('wrap', run)
    return wrap(function(...)
        threads[running()] = true
        return run(...)
    end)
end

local run_guarded = xpcall
xpcall = function(run, ...)
    if select('#', ...) == 0 then error("bad argument #2 to 'xpcall' (value expected)", 2) end
    local handler = ...
    return run_guarded(run, function(problem)
        check_run()
        return handler(problem)
    end)
end

local registered
local known_flags = {
    ['no-writes'] = true, ['allow-oom'] = true, ['allow-stale'] = true,
    ['no-cluster'] = true, ['allow-cross-slot-keys'] = true,
}
local known_fields = { function_name = true, callback = true, description = true, flags = true }

server.register_function = function(...)
    if not registered then error('register_function can only be called on FUNCTION LOAD command', 2) end
    local given, callback = ...
    if select('#', ...) == 2 then
        given = { function_name = given, callback = callback }
    elseif select('#', ...) ~= 1 or type(given) ~= 'table' then
        error('wrong number of arguments to register_function', 2)
    end
    for field in pairs(given) do
        if not known_fields[field] then error('unknown argument given to register_function', 2) end
    end
    local name, description, flags = given.function_name, given.description, {}
    callback = given.callback
    if type(name) ~= 'string' then error('function_name argument given to register_function must be a string', 2) end
    if name == '' or find(name, '[^%w_]') then
        error('Function names can only contain letters, numbers, or underscores(_) and must be at least one character long', 2)
    end
    if type(callback) ~= 'function' then error('callback argument given to register_function must be a function', 2) end
    if description ~= nil and type(description) ~= 'string' then
        error('description argument given to register_function must be a string', 2)
    end
    if given.flags ~= nil and type(given.flags) ~= 'table' then
        error('flags argument to register_function must be a table representing function flags', 2)
    end
    for position, flag in ipairs(given.flags or {}) do
        if not known_flags[flag] then error('unknown flag given', 2) end
        flags[position] = flag
    end
    for _, other in ipairs(registered) do
        if lower(other.name) == lower(name) then error('Function already exists in the library', 2) end
    end
    registered[#registered + 1] = {
        name = name,
        description = description,
        flags = flags,
        callback = function()
            local keys, values = inner.KEYS, inner.ARGV
            inner.KEYS, inner.ARGV = nil, nil
            return callback(keys, values)
        end,
    }
end
server.LOG_DEBUG, server.LOG_VERBOSE, server.LOG_NOTICE, server.LOG_WARNING = 0, 1, 2, 3

for _, name in ipairs({ 'assert', 'error', 'getmetatable', 'ipairs', 'next', 'pcall',
    'rawequal', 'rawget', 'select', 'setmetatable', 'tonumber', 'tostring', 'type', 'xpcall',
    '_VERSION' }) do
    inner[name] = globals[name]
end
local keeps_buffer = true
cjson.encode_keep_buffer = function(...)
    local value = ...
    local start = "bad argument #1 to 'encode_keep_buffer' ("
    if select('#', ...) > 1 then
        return false, "bad argument #2 to 'encode_keep_buffer' (found too many arguments)"
    elseif type(value) == 'boolean' then
        keeps_buffer = value
    elseif value == 'on' or value == 'off' then
        keeps_buffer = value == 'on'
    elseif type(value) == 'string' or type(value) == 'number' then
        return false, start .. "invalid option '" .. value .. "')"
    elseif value ~= nil then
        return false, start .. 'string expected, got ' .. type(value) .. ')'
    end
    return true, keeps_buffer
end
local function finish(succeeded, ...)
    if succeeded then return ... end
    error((...), 3)
end
for _, name in ipairs({ 'cjson', 'cmsgpack', 'struct', 'bit' }) do
    local library = {}
    for action, run in pairs(globals[name]) do
        library[action] = type(run) == 'function' and function(...) return finish(run(...)) end or run
    end
    inner[name] = locked(library)
end
for _, name in ipairs({ 'string', 'table', 'math', 'coroutine' }) do
    inner[name] = locked(globals[name])
end
inner.os = locked({ clock = os.clock })
inner.redis = locked(server)
inner.server = inner.redis
inner._G = globals
for name in pairs(inner) do globals[name] = nil end
for _, name in ipairs({ 'collectgarbage', 'dofile', 'gcinfo', 'getfenv', 'loadfile', 'module', 'pairs',
    'newproxy', 'print', 'require', 'setfenv', 'searchtext', 'isknown', 'ownversion', 'checkrun', 'coroutinesmade', 'sha1hex', 'setresp', 'package', 'io', 'debug' }) do
    globals[name] = nil
end
setmetatable(inner, {
    __index = function(_, name)
        error("Script attempted to access nonexistent global variable '" .. tostring(name) .. "'", 2)
    end,
})
setmetatable(globals, {
    __index = inner,
    __newindex = function() error('Attempt to modify a readonly table', 2) end,
    __metatable = false,
})

local function start(script, keys, values, run)
    registered = nil
    inner.KEYS, inner.ARGV, runner = keys, values, run
    local succeeded, result = pcall(script)
    if succeeded or type(result) == 'table' then return result end
    return { err = 'ERR ' .. tostring(result) }
end

local function load(library)
    inner.KEYS, inner.ARGV, registered = nil, nil, {}
    runner = function() error('commands can only be called inside a function', 0) end
    local succeeded, problem = pcall(library)
    local found = registered
    registered = nil
    if succeeded then return found end
    if type(problem) == 'table' then problem = problem.err end
    return nil, tostring(problem)
end

return start, load
