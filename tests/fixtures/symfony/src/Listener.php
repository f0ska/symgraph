<?php

namespace Fixture;

use Symfony\Component\EventDispatcher\EventSubscriberInterface;

class BaseListener
{
    public function onEvent(): void {}
}

class IntermediateListener extends BaseListener {}

final class Listener extends IntermediateListener implements EventSubscriberInterface
{
    public static function getSubscribedEvents(): array
    {
        return ['fixture.named' => ['onEvent', 11]];
    }
}
