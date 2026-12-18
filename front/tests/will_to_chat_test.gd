extends GdUnitTestSuite

## The Last will box's Paste to chat says the will a message per line, and
## splits a line too long for one chat message between words.

const HUD := preload("res://scripts/hud/hud.gd")


func test_a_will_is_said_a_line_at_a_time() -> void:
	var messages := HUD.chat_messages("N1: checked 3\n\n  N2: 3 visited 5  \n/vote 4")
	assert_array(Array(messages)).is_equal(["N1: checked 3", "N2: 3 visited 5", "/vote 4"])


func test_a_long_line_is_split_between_words() -> void:
	var line := " ".join(PackedStringArray(range(120).map(func(i: int) -> String: return "w%d" % i)))
	var messages := HUD.chat_messages(line)
	assert_int(messages.size()).is_greater(1)
	for message in messages:
		assert_int(message.length()).is_less_equal(HUD.CHAT_LIMIT)
	assert_str(" ".join(messages)).is_equal(line)


func test_an_empty_will_says_nothing() -> void:
	assert_int(HUD.chat_messages("  \n ").size()).is_equal(0)


func test_saying_never_runs_a_command() -> void:
	# Through the real client: "/vote 3" is said as chat, which needs a lobby,
	# where submit would have taken it as a vote.
	var client: Node = auto_free(ClassDB.instantiate("GameClient"))
	assert_str(client.say("/vote 3")).is_equal("Join a lobby first: /create or /join CODE.")
