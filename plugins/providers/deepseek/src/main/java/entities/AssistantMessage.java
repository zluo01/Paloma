package entities;

import com.github.zluo01.paloma.proto.v1.ConversationMessage;
import java.util.ArrayList;
import java.util.List;
import tools.jackson.core.JacksonException;
import tools.jackson.core.JsonGenerator;
import tools.jackson.databind.SerializationContext;
import tools.jackson.databind.annotation.JsonSerialize;
import tools.jackson.databind.ser.std.StdSerializer;

@JsonSerialize(using = AssistantMessage.Serializer.class)
public record AssistantMessage(String content, List<ToolCallMessage> toolCalls) implements Message {
  public static AssistantMessage from(final ConversationMessage message) {
    final var content = new StringBuilder();
    message.getMessageList().forEach(m -> content.append(m.getContent()));
    return new AssistantMessage(content.toString(), new ArrayList<>());
  }

  public void addToolCall(final ToolCallMessage toolCallMessage) {
    toolCalls.add(toolCallMessage);
  }

  static final class Serializer extends StdSerializer<AssistantMessage> {

    Serializer() {
      super(AssistantMessage.class);
    }

    @Override
    public void serialize(
        final AssistantMessage value, final JsonGenerator gen, final SerializationContext ctxt)
        throws JacksonException {
      gen.writeStartObject();
      gen.writeStringProperty("role", "assistant");

      if (!value.content().isBlank()) {
        gen.writeStringProperty("content", value.content());
      }

      if (!value.toolCalls().isEmpty()) {
        gen.writePOJOProperty("tool_calls", value.toolCalls());
      }

      gen.writeEndObject();
    }
  }
}
