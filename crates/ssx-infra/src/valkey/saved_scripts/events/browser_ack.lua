-- The first four keys and five arguments are the shared event acknowledgement.
-- Additional keys are the saved definition and browser receipt. Additional
-- arguments are the exact authoritative definition, its expiry, the digest,
-- and whether its revision matches the submitted form.
if #KEYS ~= 6 or #ARGV ~= 9 or not type_ok(KEYS[5],'string') or not type_ok(KEYS[6],'string') or #ARGV[8] ~= 64 or (ARGV[9] ~= '0' and ARGV[9] ~= '1') then return {-4,''} end
local now = instant()
local expiry = tonumber(ARGV[7])
local current = redis.call('GET',KEYS[5])
if not current or not expiry or expiry ~= expiry or expiry > 9000000000000000-300 then return {-7,''} end
-- A new definition may carry a different expiry, so confirm the bytes whose
-- authority and lifetime were checked before trusting an existing receipt.
if current ~= ARGV[6] then return {-8,''} end
local previous = redis.call('GET',KEYS[6])
if previous then
  if previous == ARGV[8] then return {0,ARGV[1]} end
  return {-8,''}
end
-- A retained receipt can confirm a completed action during storage grace.
-- Crossing logical expiry never starts or renews an acknowledgement.
if expiry <= now then return {-7,''} end
if ARGV[9] ~= '1' then return {-8,''} end
local retention = integer(ARGV[3],1,31536000)
if not retention or not cursor_valid(ARGV[1]) or not type_ok(KEYS[4],'stream') then return {-4,''} end
if cursor_cmp(ARGV[1],cutoff(now,retention)) < 0 or #redis.call('XRANGE',KEYS[4],ARGV[1],ARGV[1],'COUNT',1) ~= 1 then return {-6,''} end
local result = acknowledge({unpack(KEYS,1,4)},{unpack(ARGV,1,5)})
if result[1] >= 0 then redis.call('SETEX',KEYS[6],math.max(1,math.floor(expiry-now)+300),ARGV[8]) end
return result
