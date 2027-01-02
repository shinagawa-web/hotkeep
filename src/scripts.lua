local pcall, error, type, tostring, select = pcall, error, type, tostring, select
local pairs, setmetatable, getmetatable, rawset, loadstring, ipairs = pairs, setmetatable, getmetatable, rawset, loadstring, ipairs
local native = native
local unpack, concat = unpack, table.concat
local find, gsub, rep, sub, tonumber = string.find, string.gsub, string.rep, string.sub, tonumber
local lower, find_version, next = string.lower, string.match, next
local globals, inner, server = _G, {}, {}
local run_short, read_answer, push_lists = runshort, readanswer, pushlists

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
    error("bad argument #1 to '" .. name .. "' (string expected, got " .. found .. ')', 4)
end

local run_search = searchtext

local function search(kind, text, pattern, start)
    local succeeded, first, last, captures = run_search(kind, text, pattern, start)
    if not succeeded then error(first, 4) end
    return first, last, captures
end

local function find_start(text, start)
    start = tonumber(start or 1) or error('number expected', 4)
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
    return native(function()
        if place > #text + 1 then return nil end
        local first, last, captures = search('gmatch', text, pattern, place)
        if not first then
            place = #text + 2
            return nil
        end
        place = last < first and first + 1 or last + 1
        return unpack(captures)
    end)
end

local function find_replacement(replacement, whole, captures)
    if type(replacement) == 'function' then return replacement(unpack(captures)) end
    if type(replacement) == 'table' then return replacement[captures[1]] end
    return (gsub(replacement, '%%(.?)', function(mark)
        if mark == '0' then return whole end
        if not find(mark, '%d') then return mark == '' and '\0' or mark end
        return captures[tonumber(mark)] or error('invalid capture index', 6)
    end))
end

string.gsub = function(text, pattern, replacement, most)
    text, pattern = checked_text(text, 'gsub'), checked_text(pattern, 'gsub')
    if type(replacement) == 'number' then replacement = tostring(replacement) end
    if type(replacement) ~= 'string' and type(replacement) ~= 'table' and type(replacement) ~= 'function' then
        error("bad argument #2 to 'gsub' (string/function/table expected)", 3)
    end
    local parts, place, count = {}, 1, 0
    most = most or #text + 1
    while count < most and place <= #text + 1 do
        local first, last, captures = search('gsub', text, pattern, place)
        if not first then break end
        local whole = sub(text, first, last)
        local value = find_replacement(replacement, whole, captures) or whole
        if type(value) ~= 'string' and type(value) ~= 'number' then
            error('invalid replacement value (a ' .. type(value) .. ')', 3)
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
    text = checked_text(text, 'rep')
    if not tonumber(count) then
        local found = count == nil and 'no value' or type(count)
        error("bad argument #2 to 'rep' (number expected, got " .. found .. ')', 3)
    end
    count = tonumber(count)
    if #text == 0 or count < 1 then return '' end
    if #text * count > 2 ^ 29 then error('resulting string too large', 3) end
    return rep(text, count)
end
for _, name in ipairs({ 'find', 'match', 'gmatch', 'gsub', 'rep' }) do
    string[name] = native(string[name])
end
string.gfind = string.gmatch
local dump = string.dump
string.dump = native(function(...)
    local run = ...
    if type(run) ~= 'function' then
        local found = select('#', ...) == 0 and 'no value' or type(run)
        error("bad argument #1 to 'dump' (function expected, got " .. found .. ')', 3)
    end
    local succeeded, text = pcall(dump, run)
    if not succeeded then error(text, 3) end
    return text
end)
getmetatable('').__metatable = false

inner.unpack = native(function(...)
    local values, first, last = ...
    if type(values) ~= 'table' then
        local found = select('#', ...) == 0 and 'no value' or type(values)
        error("bad argument #1 to 'unpack' (table expected, got " .. found .. ')', 3)
    end
    local room = 8000 - select('#', ...)
    if not ((last or #values) - (first or 1) < room) then error('too many results to unpack', 3) end
    return unpack(...)
end)
inner.rawset = native(function(values, key, value)
    if getmetatable(values) == false then error('Attempt to modify a readonly table', 0) end
    return rawset(values, key, value)
end)
inner.setmetatable = native(function(...)
    if getmetatable((...)) == false then error('Attempt to modify a readonly table', 0) end
    local succeeded, result = pcall(setmetatable, ...)
    if not succeeded then error((gsub(result, "'%?'", "'setmetatable'")), 3) end
    return result
end)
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

local function show_problem(succeeded, ...)
    local problem = ...
    if not succeeded and type(problem) == 'table' and problem.err ~= nil then return false, problem.err end
    return succeeded, ...
end
inner.pcall = function(...)
    if select('#', ...) == 0 then return false, 'attempt to call a boolean value' end
    return show_problem(pcall(...))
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

server.pcall = function(...)
    local is_short, reply = run_short(...)
    if is_short then return reply end
    return read_answer()
end
server.call = function(...)
    local is_short, reply = run_short(...)
    if is_short then return reply end
    reply = read_answer()
    if type(reply) == 'table' and reply.err then error(reply, 0) end
    return reply
end
local function read_text(...)
    local text = ...
    return select('#', ...) == 1 and type(text) == 'string' and text
end
server.error_reply = function(...)
    local text = read_text(...)
    if not text then return { err = 'ERR wrong number or type of arguments' } end
    text = gsub(text, '^%-', '')
    return { err = find(text, ' ', 1, true) and text or 'ERR ' .. text }
end
server.status_reply = function(...)
    local text = read_text(...)
    return text and { ok = text } or { err = 'ERR wrong number or type of arguments' }
end
local run_sha1hex, set_protocol = sha1hex, setresp
server.sha1hex = function(...)
    if select('#', ...) ~= 1 then refuse('wrong number of arguments') end
    local text = ...
    return run_sha1hex((type(text) == 'string' or type(text) == 'number') and text or '')
end
server.setresp = function(...)
    if select('#', ...) ~= 1 then refuse('server.setresp() requires one argument.') end
    local version = tonumber((...)) or 0
    version = version - version % 1
    if version ~= 2 and version ~= 3 then refuse('RESP version must be 2 or 3.') end
    set_protocol(version)
end
server.replicate_commands = function() return true end
server.log = function(...)
    if select('#', ...) < 2 then refuse('server.log() requires two arguments or more.') end
    local level = tonumber((...)) or refuse('First argument must be a number (log level).')
    if level <= -1 or level >= 4 then refuse('Invalid log level.') end
end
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

local is_known, is_allowed = isknown, isallowed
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
    return is_allowed(words)
end

local function number_of(version)
    local major, minor, patch = find_version(version, '(%d+)%.(%d+)%.(%d+)')
    return major * 65536 + minor * 256 + patch
end
server.SERVER_NAME = 'hotkeep'
server.REDIS_VERSION, server.VALKEY_VERSION = redisversion, ownversion
server.REDIS_VERSION_NUM = number_of(redisversion)
server.VALKEY_VERSION_NUM = number_of(ownversion)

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

local find_place, registered = findplace, nil
local given_keys, given_values, has_lists, is_loading
local known_flags = {
    ['no-writes'] = true, ['allow-oom'] = true, ['allow-stale'] = true,
    ['no-cluster'] = true, ['allow-cross-slot-keys'] = true,
}
local known_fields = { function_name = true, callback = true, description = true, flags = true }

local function is_text(value) return type(value) == 'string' or type(value) == 'number' end

local register = native(function(...)
    if not registered then refuse('server.register_function can only be called on FUNCTION LOAD command') end
    local given, callback = ...
    local count = select('#', ...)
    if count == 2 then
        if not is_text(given) then refuse('first argument to server.register_function must be a string') end
        if type(callback) ~= 'function' then refuse('second argument to server.register_function must be a function') end
        given = { function_name = given, callback = callback }
    elseif count ~= 1 then
        refuse('wrong number of arguments to server.register_function')
    elseif type(given) ~= 'table' then
        refuse('calling server.register_function with a single argument is only applicable to Lua table (representing named arguments).')
    end
    local fields = {}
    for field, value in pairs(given) do
        if not is_text(field) then
            refuse('named argument key given to server.register_function is not a string')
        end
        field = lower(field)
        if not known_fields[field] then refuse('unknown argument given to server.register_function') end
        fields[field] = value
    end
    local name, description, flags = fields.function_name, fields.description, {}
    callback = fields.callback
    if name == nil then refuse('server.register_function must get a function name argument') end
    if callback == nil then refuse('server.register_function must get a callback argument') end
    if type(callback) ~= 'function' then refuse('callback argument given to server.register_function must be a function') end
    if not is_text(name) then refuse('function_name argument given to server.register_function must be a string') end
    if description ~= nil and not is_text(description) then
        refuse('description argument given to server.register_function must be a string')
    end
    if fields.flags ~= nil and type(fields.flags) ~= 'table' then
        refuse('flags argument to server.register_function must be a table representing function flags')
    end
    for position, flag in ipairs(fields.flags or {}) do
        if not known_flags[flag] then refuse('unknown flag given') end
        flags[position] = flag
    end
    name = tostring(name)
    if name == '' or find(name, '[^%w_]') then
        error({ whole = 'Function names can only contain letters, numbers, or underscores(_) and must be at least one character long' })
    end
    for _, other in ipairs(registered) do
        if lower(other.name) == lower(name) then error({ whole = 'Function already exists in the library' }) end
    end
    registered[#registered + 1] = {
        name = name,
        description = description,
        flags = flags,
        callback = function()
            local keys, values = given_keys, given_values
            given_keys, given_values = nil, nil
            return callback(keys, values)
        end,
    }
end)
for _, name in ipairs({ 'call', 'log', 'setresp', 'set_repl', 'sha1hex', 'acl_check_cmd' }) do
    server[name] = native(server[name])
end
server.LOG_DEBUG, server.LOG_VERBOSE, server.LOG_NOTICE, server.LOG_WARNING = 0, 1, 2, 3

for _, name in ipairs({ 'assert', 'error', 'ipairs', 'next',
    'rawequal', 'rawget', 'select', 'tonumber', 'tostring', 'type', 'xpcall',
    '_VERSION' }) do
    inner[name] = globals[name]
end
local function finish(succeeded, ...)
    if succeeded then return ... end
    error((...), 4)
end
local function open(actions)
    local library = {}
    for action, run in pairs(actions) do
        library[action] = type(run) == 'function' and native(function(...) return finish(run(...)) end) or run
    end
    return library
end
for _, name in ipairs({ 'cmsgpack', 'struct', 'bit' }) do
    inner[name] = locked(open(globals[name]))
end

local make_json, is_json_changed = makejson, false
local function open_json(actions)
    actions.reset = nil
    local library = open(actions)
    library.new = native(function() return open_json(make_json()) end)
    return library
end
local json = make_json()
local reset_json = json.reset
for action, run in pairs(json) do
    if find(action, 'code_') then
        json[action] = function(...)
            is_json_changed = true
            return run(...)
        end
    end
end
inner.cjson = locked(open_json(json))
for _, name in ipairs({ 'string', 'table', 'math', 'coroutine' }) do
    inner[name] = locked(globals[name])
end
inner.os = locked({ clock = os.clock })
inner.redis = locked(server)
inner.server = inner.redis
inner._G = globals

local function only_known(values)
    return setmetatable(values, {
        __index = function(_, name)
            error("Script attempted to access nonexistent global variable '" .. tostring(name) .. "'", 2)
        end,
    })
end
local text_actions = locked({ __index = inner.string })
local global_actions = locked({ __index = getmetatable(only_known(inner)).__index })
inner.getmetatable = native(function(...)
    if select('#', ...) == 0 then error("bad argument #1 to 'getmetatable' (value expected)", 3) end
    local value = ...
    if type(value) == 'string' then return text_actions end
    if value == globals then return global_actions end
    if contents[value] then return nil end
    return getmetatable(value)
end)

local while_loading = only_known({ register_function = register })
for _, name in ipairs({ 'log', 'LOG_DEBUG', 'LOG_VERBOSE', 'LOG_NOTICE', 'LOG_WARNING', 'SERVER_NAME',
    'REDIS_VERSION', 'REDIS_VERSION_NUM', 'VALKEY_VERSION', 'VALKEY_VERSION_NUM' }) do
    while_loading[name] = server[name]
end
while_loading = locked(while_loading)
local loading = only_known({ redis = while_loading, server = while_loading })

for name in pairs(inner) do globals[name] = nil end
for _, name in ipairs({ 'collectgarbage', 'dofile', 'gcinfo', 'getfenv', 'loadfile', 'module', 'pairs',
    'newproxy', 'print', 'require', 'setfenv', 'searchtext', 'isknown', 'runshort', 'readanswer', 'pushlists', 'ownversion', 'redisversion', 'native', 'findplace', 'setmetatable', 'checkrun', 'coroutinesmade', 'sha1hex', 'setresp', 'makejson', 'package', 'io', 'debug' }) do
    globals[name] = nil
end
local searched = {
    __index = inner,
    __newindex = function() error('Attempt to modify a readonly table', 2) end,
    __metatable = false,
}
setmetatable(globals, searched)

local function explain(problem)
    local text = 'ERR ' .. tostring(problem)
    if type(problem) == 'table' then text = tostring(problem.err or 'ERR unknown error') end
    local place = find_place()
    return { err = place and text .. ' script: on ' .. place .. '.' or text }
end

local function start(script, words, is_function)
    if is_loading then registered, searched.__index, is_loading = nil, inner, false end
    if is_json_changed then
        reset_json()
        is_json_changed = false
    end
    if is_function then
        if has_lists then inner.KEYS, inner.ARGV, has_lists = nil, nil, false end
        given_keys, given_values = push_lists(words)
    else
        inner.KEYS, inner.ARGV = push_lists(words)
        has_lists = true
    end
    local succeeded, result = run_guarded(script, explain)
    if succeeded or type(result) == 'table' then return result end
    return { err = 'ERR ' .. tostring(result) }
end

local function load(library)
    registered, searched.__index, is_loading = {}, loading, true
    local succeeded, problem = pcall(library)
    local found = registered
    registered = nil
    if succeeded then return found end
    if type(problem) ~= 'table' then problem = { err = 'ERR ' .. tostring(problem) } end
    return nil, problem.whole or 'Error registering functions: ' .. tostring(problem.err)
end

return start, load
