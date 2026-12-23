<?php

namespace Fixture;

use Symfony\Component\EventDispatcher\EventSubscriberInterface;

class BaseWorkflowListener
{
    public function onInherited(): void {}
}

final class WorkflowListener extends BaseWorkflowListener implements EventSubscriberInterface
{
    public static function getSubscribedEvents(): array
    {
        return [
            'workflow.guard' => 'onKnown',
            'workflow.article.entered.published' => 'onKnown',
            'workflow.order.return.completed.close.now' => 'onKnown',
            'workflow.article.enter.archived' => 'onPlace',
            'workflow.order.return.guard.reopen' => 'onTransition',
            'workflow.invoice.completed' => 'onInherited',
            'workflow.article.changed' => 'onUnknownType',
        ];
    }

    public function onKnown(): void {}

    public function onPlace(): void {}

    public function onTransition(): void {}

    public function onUnknownType(): void {}

    public function onSeparate(): void {}
}
