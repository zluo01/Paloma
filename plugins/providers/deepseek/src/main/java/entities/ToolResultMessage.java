package entities;

import tools.jackson.core.JacksonException;
import tools.jackson.core.JsonGenerator;
import tools.jackson.databind.SerializationContext;
import tools.jackson.databind.annotation.JsonSerialize;
import tools.jackson.databind.ser.std.StdSerializer;

@JsonSerialize(using = ToolResultMessage.Serializer.class)
public record ToolResultMessage(String id, String output) implements Message {

  static final class Serializer extends StdSerializer<ToolResultMessage> {

    Serializer() {
      super(ToolResultMessage.class);
    }

    @Override
    public void serialize(
        final ToolResultMessage value, final JsonGenerator gen, final SerializationContext ctxt)
        throws JacksonException {
      gen.writeStartObject();
      gen.writeStringProperty("role", "tool");
      gen.writeStringProperty("tool_call_id", value.id());
      gen.writeStringProperty("content", value.output());
      gen.writeEndObject();
    }
  }
}
