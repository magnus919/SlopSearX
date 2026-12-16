-- A receipt is authoritative only for this currently retained record and marker.
local raw = redis.call('GET', KEYS[1])
if not raw then return -2 end
local marker = redis.call('GET', KEYS[2]) or ''
-- A fresh authorization must observe these bytes before a receipt can match.
if raw ~= ARGV[1] or marker ~= ARGV[2] then return -4 end
local receipt = redis.call('GET', KEYS[4])
if receipt then return receipt == ARGV[3] and 0 or -1 end
if ARGV[4] == '' then return -1 end
local remaining = redis.call('PTTL', KEYS[1])
local time = redis.call('TIME')
local now = tonumber(time[1]) + tonumber(time[2]) / 1000000
if remaining <= 0 or now >= tonumber(ARGV[5]) then return -1 end
local lease = redis.call('PTTL', KEYS[3])
if ARGV[4] == 'retry' and lease ~= -2 then return -1 end
for i = 5, 6 do
    local key_type = redis.call('TYPE', KEYS[i]).ok
    if key_type ~= 'none' and key_type ~= 'zset' then return -3 end
end
if ARGV[4] == 'cancel' then
    redis.call('PSETEX', KEYS[2], remaining, cjson.encode({cancel_requested=true,requested_at=now}))
else
    redis.call('SETEX', KEYS[1], ARGV[6], ARGV[7])
end
-- Same discovery keys and TIME/lease schedule as normal research admission.
redis.call('ZADD', KEYS[5], now + math.max(lease, 0) / 1000, ARGV[8])
redis.call('ZADD', KEYS[6], 'NX', 0, ARGV[9])
redis.call('SETEX', KEYS[4], 600, ARGV[3])
return 1
